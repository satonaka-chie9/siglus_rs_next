//! Realistic *in-game* flow probe for the script-driven SAVE/LOAD screens.
//!
//! Unlike `saveload_probe.rs` (which boots `__sys_saveload` directly), this
//! example reproduces the production call path:
//!
//! 1. boot the VM on the real project (`#START_SCENE`),
//! 2. reach a real game stage by loading an existing `savedata/NNNN.sav`
//!    through `syscom::menu_load_slot` (or by clicking through `_start`),
//! 3. open the menu exactly like `siglus_engine`/`SiglusHost` do:
//!    `SceneVm::call_syscom_configured_scene("SAVE_SCENE"|"LOAD_SCENE")` +
//!    `ensure_requested_script_proc` + `suspend_wait_for_syscom_excall`,
//! 4. drive the SCRIPT proc with the host `pump_vm` loop,
//! 5. inject mouse clicks and dump the full input/button/mwnd/excall state.
//!
//! ```text
//! cargo run --release --features virtual-clock --example saveload_flow -- \
//!     <project dir> [menu] [slot]
//! ```
//!
//! `menu` is `save` or `load` (default `load`), `slot` is the savedata index
//! used to reach the in-game state (default 1).
//!
//! Environment:
//! - `SIGLUS_FLOW_ENTRY`       `load` (default) or `boot` (click through _start)
//! - `SIGLUS_FLOW_BOOT_FRAMES` frames of outer-game pumping (default 120)
//! - `SIGLUS_FLOW_OPEN_FRAMES` frames after opening the menu (default 120)
//! - `SIGLUS_FLOW_ACTIONS`     `frame:x:y[,frame:x:y...]`, frames relative to
//!                             the first frame after the menu opened
//! - `SIGLUS_FLOW_ACTION_UP_DELAY`   frames between down and up (default 3)
//! - `SIGLUS_FLOW_MOVE_AHEAD`  frames the mouse move precedes the press (default 2)
//! - `SIGLUS_FLOW_DUMP_EVERY`  dump the whole state every N frames
//! - `SIGLUS_FLOW_TOTAL_FRAMES` hard cap for the whole run (default 4000)
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use siglus_assets::scene_pck::ScenePck;
use siglus_scene_vm::runtime::forms::syscom;
use siglus_scene_vm::runtime::globals::{ObjectState, SyscomPendingProcKind};
use siglus_scene_vm::runtime::input::VmMouseButton;
use siglus_scene_vm::runtime::wait::VmWait;
use siglus_scene_vm::runtime::{CommandContext, ProcKind};
use siglus_scene_vm::scene_stream::SceneStream;
use siglus_scene_vm::vm::{SceneVm, VmConfig};

/// Mirrors `runtime::forms::excall::EXCALL_LOCAL_NS_XOR`.
const EXCALL_LOCAL_NS_XOR: u32 = 0x4000;
/// Mirrors `runtime::forms::codes::FORM_GLOBAL_STAGE` (used when the project
/// does not remap the element id).
const FORM_GLOBAL_STAGE_DEFAULT: u32 = 49;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcType {
    Script,
    GameTimerStart,
}

/// The parts of `SiglusHost`/`App` that own the C++ proc stack and the
/// suspended outer waits.
struct HostFlow {
    stack: Vec<ProcType>,
    suspended_waits: Vec<(usize, VmWait, String)>,
    load_completed: bool,
}

impl HostFlow {
    fn new() -> Self {
        Self {
            stack: vec![ProcType::Script],
            suspended_waits: Vec::new(),
            load_completed: false,
        }
    }
}

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn actions_from(key: &str) -> Vec<(u32, i32, i32)> {
    std::env::var(key)
        .unwrap_or_default()
        .split([',', ' '])
        .filter_map(|item| {
            let mut parts = item.split(':');
            let frame = parts.next()?.trim().parse::<u32>().ok()?;
            let x = parts.next()?.trim().parse::<i32>().ok()?;
            let y = parts.next()?.trim().parse::<i32>().ok()?;
            Some((frame, x, y))
        })
        .collect()
}

fn actions() -> Vec<(u32, i32, i32)> {
    actions_from("SIGLUS_FLOW_ACTIONS")
}

/// Read-only replica of the private `CommandContext::active_button_stage_form_id`.
fn active_button_stage_form_id(ctx: &CommandContext) -> Option<u32> {
    let normal = if ctx.ids.form_global_stage != 0 {
        ctx.ids.form_global_stage
    } else {
        FORM_GLOBAL_STAGE_DEFAULT
    };
    if ctx.excall_state.ex_call_flag {
        if ctx.excall_state.ready {
            Some(normal ^ EXCALL_LOCAL_NS_XOR)
        } else {
            None
        }
    } else {
        Some(normal)
    }
}

fn normal_stage_form(ctx: &CommandContext) -> u32 {
    if ctx.ids.form_global_stage != 0 {
        ctx.ids.form_global_stage
    } else {
        FORM_GLOBAL_STAGE_DEFAULT
    }
}

fn object_position(vm: &SceneVm<'static>, obj: &ObjectState) -> (i64, i64) {
    let x = obj
        .lookup_int_prop(&vm.ctx.ids, vm.ctx.ids.obj_x)
        .unwrap_or(0);
    let y = obj
        .lookup_int_prop(&vm.ctx.ids, vm.ctx.ids.obj_y)
        .unwrap_or(0);
    (x, y)
}

/// One-line global input/routing state: this is what decides which clicks are
/// swallowed (`runtime/mod.rs::on_mouse_down` dispatch order).
fn dump_route(vm: &SceneVm<'static>, label: &str) {
    let ctx = &vm.ctx;
    let mwnd_selection_present: Vec<String> = ctx
        .globals
        .stage_forms
        .iter()
        .flat_map(|(form, st)| {
            st.mwnd_lists.iter().flat_map(move |(stage, list)| {
                list.iter().enumerate().map(move |(idx, m)| {
                    format!(
                        "f{form}/s{stage}/m{idx}(open={} sel={} focused={})",
                        m.open,
                        m.selection.is_some(),
                        ctx.globals.focused_stage_mwnd == Some((*form, *stage, idx))
                    )
                })
            })
        })
        .collect();
    let message_button_groups: Vec<String> = ctx
        .globals
        .stage_forms
        .iter()
        .flat_map(|(form, st)| {
            st.group_lists.iter().flat_map(move |(stage, groups)| {
                groups.iter().enumerate().filter_map(move |(gi, g)| {
                    if g.is_doing() && g.hit_message_button {
                        Some(format!("f{form}/s{stage}/g{gi}(hit_btn={})", g.hit_button_no))
                    } else {
                        None
                    }
                })
            })
        })
        .collect();
    eprintln!(
        "[FLOW][ROUTE {label}] scene={:?} line={} halted={} wait(key={} msg_key={} reveal={} modal={} gen={}) form_normal={} form_excall_local={} active_button_form={:?} excall(flag={} ready={} pending_free={}) focused_mwnd={:?} focused_group={:?} mouse=({},{}) msg_back_open={} syscom_pending={:?} menu_open={}",
        vm.current_scene_name(),
        vm.current_line_no(),
        vm.is_halted(),
        ctx.wait.waiting_for_key(),
        ctx.wait.message_key_waiting(),
        ctx.wait.message_reveal_waiting(),
        ctx.wait.system_modal_active(),
        ctx.wait.block_generation(),
        normal_stage_form(ctx),
        normal_stage_form(ctx) ^ EXCALL_LOCAL_NS_XOR,
        active_button_stage_form_id(ctx),
        ctx.excall_state.ex_call_flag,
        ctx.excall_state.ready,
        ctx.excall_state.pending_free,
        ctx.globals.focused_stage_mwnd,
        ctx.globals.focused_stage_group,
        ctx.input.mouse_x,
        ctx.input.mouse_y,
        ctx.globals.syscom.msg_back_open,
        ctx.globals.syscom.pending_proc.as_ref().map(|p| p.kind),
        ctx.globals.syscom.menu_open,
    );
    eprintln!(
        "[FLOW][ROUTE {label}] mwnds=[{}] mwnd_message_button_hit_groups=[{}]",
        mwnd_selection_present.join(", "),
        message_button_groups.join(", ")
    );
}

fn dump_objects(vm: &mut SceneVm<'static>, label: &str) {
    let dump_all = std::env::var("SIGLUS_FLOW_DUMP_ALL").is_ok();
    fn recur(vm: &SceneVm<'static>, obj: &ObjectState, depth: usize, dump_all: bool) {
        if obj.used {
            let disp = obj
                .lookup_int_prop(&vm.ctx.ids, vm.ctx.ids.obj_disp)
                .unwrap_or(0);
            let (x, y) = object_position(vm, obj);
            let f = obj.runtime.prop_lists.f.clone();
            if dump_all || disp != 0 || obj.button.enabled || !f.is_empty() {
                eprintln!(
                    "{}obj file={:?} str={:?} gan={:?} thumb_no={} type={} disp={} pos={}x{} btn={} grp={} act={} state={} hit={} pushed={} decided_btn_state={:?} sys={} mode={:?}",
                    "  ".repeat(depth),
                    obj.file_name,
                    obj.string_value,
                    obj.gan_file,
                    obj.thumb_save_no,
                    obj.object_type,
                    disp,
                    x,
                    y,
                    obj.button.button_no,
                    obj.button.group_no,
                    obj.button.action_no,
                    obj.button.state,
                    obj.button.hit,
                    obj.button.pushed,
                    obj.button.state,
                    obj.button.sys_type,
                    obj.button.mode,
                );
            }
        }
        for child in obj.runtime.child_objects.iter() {
            if child.used {
                recur(vm, child, depth + 1, dump_all);
            }
        }
    }

    eprintln!(
        "==== flow dump {label} scene={:?} line={} ====",
        vm.current_scene_name(),
        vm.current_line_no()
    );
    dump_route(vm, label);
    let mut forms: Vec<u32> = vm.ctx.globals.stage_forms.keys().copied().collect();
    forms.sort();
    for form_id in forms {
        let Some(st) = vm.ctx.globals.stage_forms.get(&form_id) else {
            continue;
        };
        let is_active = active_button_stage_form_id(&vm.ctx) == Some(form_id);
        eprintln!("-- stage form {form_id} (hit-tested={is_active}) --");
        let mut group_keys: Vec<i64> = st.group_lists.keys().copied().collect();
        group_keys.sort();
        for key in group_keys {
            let Some(groups) = st.group_lists.get(&key) else {
                continue;
            };
            for (idx, g) in groups.iter().enumerate() {
                eprintln!(
                    "group[f{form_id}/{key}/{idx}] doing={} started={} pause={} wait={} cancel={} hit_btn={} hit_slot={:?} pushed_btn={} decided_btn={} result_btn={} hit_msgbtn={} pushed_msgbtn={}",
                    g.is_doing(),
                    g.started,
                    g.pause_flag,
                    g.wait_flag,
                    g.cancel_flag,
                    g.hit_button_no,
                    g.hit_runtime_slot,
                    g.pushed_button_no,
                    g.decided_button_no,
                    g.result_button_no,
                    g.hit_message_button,
                    g.pushed_message_button
                );
            }
        }
        let mut obj_keys: Vec<i64> = st.object_lists.keys().copied().collect();
        obj_keys.sort();
        for key in obj_keys {
            let Some(objs) = st.object_lists.get(&key) else {
                continue;
            };
            eprintln!("object list f{form_id} key {key} count={}", objs.len());
            for obj in objs {
                recur(vm, obj, 1, dump_all);
            }
        }
    }
    thumb_summary(vm, label);
}

/// Which savedata/*.png thumbnails the save/load page is currently drawing.
fn thumb_summary(vm: &mut SceneVm<'static>, label: &str) {
    let frame = vm.ctx.render_frame_with_effects();
    let mut thumbs = Vec::new();
    for item in &frame.sprites {
        let sprite = &item.sprite;
        if !sprite.visible {
            continue;
        }
        let Some(handle) = sprite.image_id.as_ref() else {
            continue;
        };
        let Some(info) = vm.ctx.images.debug_image_info(handle) else {
            continue;
        };
        let Some(path) = info.source_path else {
            continue;
        };
        let path = path.to_string_lossy();
        if let Some(idx) = path.rfind("savedata/") {
            let name = &path[idx + "savedata/".len()..];
            let entry = format!(
                "{name}@{}x{}+{}+{}",
                vm.ctx
                    .images
                    .get(handle)
                    .map(|i| i.width)
                    .unwrap_or(0),
                vm.ctx
                    .images
                    .get(handle)
                    .map(|i| i.height)
                    .unwrap_or(0),
                sprite.x,
                sprite.y
            );
            if !thumbs.contains(&entry) {
                thumbs.push(entry);
            }
        }
    }
    thumbs.sort();
    eprintln!("==== flow thumbs {label} ====: {thumbs:?}");
}

fn ensure_requested_script_proc(vm: &mut SceneVm<'static>, flow: &mut HostFlow) {
    if vm.take_script_proc_request() {
        eprintln!(
            "[FLOW][PROC] push SCRIPT proc (ex_call) scene={:?} line={} flow={:?}",
            vm.current_scene_name(),
            vm.current_line_no(),
            flow.stack
        );
        flow.stack.push(ProcType::Script);
    }
}

fn suspend_wait_for_syscom_excall(vm: &mut SceneVm<'static>, flow: &mut HostFlow, key: &str) {
    let flow_depth = flow.stack.len();
    let saved_wait = std::mem::take(&mut vm.ctx.wait);
    vm.ctx.input.use_current();
    vm.ctx.script_input.use_current();
    flow.suspended_waits.push((flow_depth, saved_wait, key.to_string()));
    eprintln!(
        "[FLOW][PROC] suspend_wait key={} flow_depth={} scene={:?} line={} flow={:?}",
        key,
        flow_depth,
        vm.current_scene_name(),
        vm.current_line_no(),
        flow.stack
    );
}

fn restore_wait_after_syscom_excall(vm: &mut SceneVm<'static>, flow: &mut HostFlow, depth: usize) {
    let should_restore = flow
        .suspended_waits
        .last()
        .map(|(d, _, _)| *d == depth)
        .unwrap_or(false);
    if !should_restore {
        return;
    }
    let Some((_d, saved_wait, key)) = flow.suspended_waits.pop() else {
        return;
    };
    vm.ctx.wait = saved_wait;
    vm.ctx.input.clear_all();
    vm.ctx.script_input.clear_all();
    if key == "SAVE_SCENE" {
        syscom::free_runtime_save_thumb_capture(&mut vm.ctx, syscom::CAPTURE_PRIOR_SAVE);
    }
    eprintln!(
        "[FLOW][PROC] restore_wait key={} remaining={} scene={:?} line={}",
        key,
        flow.suspended_waits.len(),
        vm.current_scene_name(),
        vm.current_line_no()
    );
}

fn finish_runtime_load(vm: &mut SceneVm<'static>, flow: &mut HostFlow) {
    flow.stack.clear();
    flow.suspended_waits.clear();
    vm.ctx.globals.syscom.pending_proc = None;
    vm.ctx.globals.syscom.menu_open = false;
    vm.ctx.globals.syscom.menu_kind = None;
    vm.ctx.globals.syscom.msg_back_open = false;
    flow.stack.push(ProcType::GameTimerStart);
    flow.stack.push(ProcType::Script);
    flow.load_completed = true;
    eprintln!(
        "[FLOW][PROC] runtime load completed; flow reset scene={:?} line={}",
        vm.current_scene_name(),
        vm.current_line_no()
    );
}

fn open_configured_scene(vm: &mut SceneVm<'static>, flow: &mut HostFlow, key: &str) -> Result<bool> {
    let opened = vm.call_syscom_configured_scene(key)?;
    if opened {
        ensure_requested_script_proc(vm, flow);
        suspend_wait_for_syscom_excall(vm, flow, key);
    }
    Ok(opened)
}

fn consume_syscom_pending_proc(vm: &mut SceneVm<'static>, flow: &mut HostFlow) -> Result<bool> {
    let Some(proc) = vm.ctx.globals.syscom.pending_proc.take() else {
        return Ok(false);
    };
    vm.ctx.globals.syscom.menu_open = false;
    vm.ctx.globals.syscom.menu_kind = None;
    if proc.kind != SyscomPendingProcKind::MsgBack {
        vm.ctx.globals.syscom.msg_back_open = false;
    }
    eprintln!(
        "[FLOW][PROC] consume_syscom_pending kind={:?} save_id={} scene={:?} line={} flow={:?}",
        proc.kind,
        proc.save_id,
        vm.current_scene_name(),
        vm.current_line_no(),
        flow.stack
    );
    match proc.kind {
        SyscomPendingProcKind::OpenSave => {
            open_configured_scene(vm, flow, "SAVE_SCENE")?;
            Ok(true)
        }
        SyscomPendingProcKind::OpenLoad => {
            open_configured_scene(vm, flow, "LOAD_SCENE")?;
            Ok(true)
        }
        SyscomPendingProcKind::OpenSyscomMenu => {
            open_configured_scene(vm, flow, "CANCEL_SCENE")?;
            Ok(true)
        }
        SyscomPendingProcKind::Save => {
            syscom::menu_save_slot(&mut vm.ctx, false, proc.save_id.max(0) as usize);
            // This harness stands in for the host's overwrite warning: the
            // SAVE command suspended the caller on the system modal, so write
            // now and release it before the script resumes.
            vm.drain_runtime_save_load_requests()?;
            syscom::write_global_save(&vm.ctx);
            vm.ctx.wait.finish_system_modal_void();
            Ok(true)
        }
        SyscomPendingProcKind::Load => {
            syscom::menu_load_slot(&mut vm.ctx, false, proc.save_id.max(0) as usize);
            Ok(true)
        }
        SyscomPendingProcKind::QuickSave => {
            syscom::menu_save_slot(&mut vm.ctx, true, proc.save_id.max(0) as usize);
            vm.drain_runtime_save_load_requests()?;
            syscom::write_global_save(&vm.ctx);
            vm.ctx.wait.finish_system_modal_void();
            Ok(true)
        }
        SyscomPendingProcKind::QuickLoad => {
            syscom::menu_load_slot(&mut vm.ctx, true, proc.save_id.max(0) as usize);
            Ok(true)
        }
        SyscomPendingProcKind::EndGame
        | SyscomPendingProcKind::ReturnToSel
        | SyscomPendingProcKind::ReturnToMenu
        | SyscomPendingProcKind::RestartScene
        | SyscomPendingProcKind::BacklogLoad
        | SyscomPendingProcKind::MsgBack
        | SyscomPendingProcKind::OpenConfig
        | SyscomPendingProcKind::OpenConfigDialog => Ok(false),
    }
}

/// Frame-accurate replica of `SiglusHost::pump_vm` (SCRIPT/GAME_TIMER_START only).
fn pump_vm(vm: &mut SceneVm<'static>, flow: &mut HostFlow) -> Result<()> {
    ensure_requested_script_proc(vm, flow);
    vm.process_pending_button_actions()?;
    if vm.ctx.globals.syscom.pending_proc.is_some() {
        consume_syscom_pending_proc(vm, flow)?;
        ensure_requested_script_proc(vm, flow);
    }

    vm.begin_script_proc_pump();
    for _iter in 0..4000usize {
        let Some(proc) = flow.stack.last().copied() else {
            return Ok(());
        };
        match proc {
            ProcType::GameTimerStart => {
                flow.stack.pop();
                continue;
            }
            ProcType::Script => {
                let gen_before = vm.proc_generation();
                let running = vm.run_script_proc_continue()?;
                if vm.take_runtime_load_completed() {
                    finish_runtime_load(vm, flow);
                    return Ok(());
                }
                let boundary = vm.proc_generation() != gen_before;
                let boundary_kind = vm.last_proc_kind();
                let pop_script_proc = vm.take_script_proc_pop_request();
                let halted = vm.is_halted();
                let pending = vm.ctx.globals.syscom.pending_proc.is_some();
                let blocked = if pending { false } else { vm.is_blocked() };

                ensure_requested_script_proc(vm, flow);
                if pop_script_proc {
                    let popped_depth = flow.stack.len();
                    flow.stack.pop();
                    restore_wait_after_syscom_excall(vm, flow, popped_depth);
                    continue;
                }
                if !running || halted {
                    flow.stack.pop();
                    continue;
                }
                if pending {
                    if consume_syscom_pending_proc(vm, flow)? {
                        continue;
                    }
                    if vm.is_blocked() {
                        break;
                    }
                } else if boundary {
                    match boundary_kind {
                        ProcKind::Disp | ProcKind::Frame => break,
                        _ => {
                            if blocked {
                                break;
                            }
                            continue;
                        }
                    }
                } else if blocked {
                    break;
                }
            }
        }
        break;
    }
    Ok(())
}

/// One engine frame: input -> pump -> element frame (tick_frame).
fn step_frame(vm: &mut SceneVm<'static>, flow: &mut HostFlow) -> Result<()> {
    siglus_scene_vm::platform_time::advance_virtual_clock(Duration::from_millis(16));
    pump_vm(vm, flow)?;
    if vm.take_runtime_load_completed() {
        finish_runtime_load(vm, flow);
        return Ok(());
    }
    vm.tick_frame()?;
    if vm.take_runtime_load_completed() {
        finish_runtime_load(vm, flow);
        return Ok(());
    }
    if vm.ctx.globals.syscom.pending_proc.is_some() {
        consume_syscom_pending_proc(vm, flow)?;
        ensure_requested_script_proc(vm, flow);
    }
    ensure_requested_script_proc(vm, flow);
    Ok(())
}

fn inject_click(vm: &mut SceneVm<'static>, x: i32, y: i32, down: bool, up: bool) {
    vm.ctx.on_mouse_move(x, y);
    if down {
        vm.ctx.on_mouse_down(VmMouseButton::Left);
    }
    if up {
        vm.ctx.on_mouse_up(VmMouseButton::Left);
    }
}

/// Drive one frame's worth of scheduled clicks: move first, then press, then
/// release, matching the order the winit shell sees OS events arrive in.
fn apply_actions(
    vm: &mut SceneVm<'static>,
    acts: &[(u32, i32, i32)],
    frame: u32,
    move_ahead: u32,
    up_delay: u32,
) {
    for (af, ax, ay) in acts {
        let af = *af as i64;
        let f = frame as i64;
        if f == af - move_ahead as i64 {
            vm.ctx.on_mouse_move(*ax, *ay);
        }
        if f == af {
            inject_click(vm, *ax, *ay, true, false);
            eprintln!("[FLOW] frame {frame} mouse_down at ({ax},{ay})");
            dump_route(vm, &format!("pre-pump down {frame}"));
        }
        if f == af + up_delay as i64 {
            inject_click(vm, *ax, *ay, false, true);
            eprintln!("[FLOW] frame {frame} mouse_up at ({ax},{ay})");
            dump_route(vm, &format!("pre-pump up {frame}"));
        }
    }
}

fn main() -> Result<()> {
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("error"))
        .try_init();
    let mut args = std::env::args().skip(1);
    let project = PathBuf::from(
        args.next()
            .context("usage: saveload_flow <project> [save|load] [slot]")?,
    );
    let menu = args.next().unwrap_or_else(|| "load".to_string());
    let entry_slot: usize = args
        .next()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let entry = std::env::var("SIGLUS_FLOW_ENTRY").unwrap_or_else(|_| "load".to_string());
    let boot_frames = env_u64("SIGLUS_FLOW_BOOT_FRAMES", 120) as u32;
    let open_frames = env_u64("SIGLUS_FLOW_OPEN_FRAMES", 120) as u32;
    let total_cap = env_u64("SIGLUS_FLOW_TOTAL_FRAMES", 4000) as u32;
    let up_delay = env_u64("SIGLUS_FLOW_ACTION_UP_DELAY", 3) as u32;
    let move_ahead = env_u64("SIGLUS_FLOW_MOVE_AHEAD", 2) as u32;
    let dump_every = env_u64("SIGLUS_FLOW_DUMP_EVERY", 0) as u32;
    let actions = actions();
    let p1_actions = actions_from("SIGLUS_FLOW_PHASE1_ACTIONS");

    // ---- boot exactly like SiglusHost::init_vm -----------------------------
    let project_display = project.display().to_string();
    let pck_path = siglus_scene_vm::resource::find_scene_pck_path(&project)?;
    let options = siglus_scene_vm::resource::load_scene_pck_decode_options(&project)?;
    let pack = ScenePck::load_lazy(&pck_path, &options)?;
    let mut ctx = CommandContext::new(project);
    let (mut start_scene, mut start_z) = ctx
        .tables
        .gameexe
        .as_ref()
        .and_then(|cfg| {
            let entry = cfg
                .get_entry("#START_SCENE")
                .or_else(|| cfg.get_entry("START_SCENE"))?;
            let name = entry.item_unquoted(0)?.trim().trim_matches('"').to_string();
            let z = entry
                .item_unquoted(1)
                .and_then(|v| v.trim().parse::<i32>().ok())
                .unwrap_or(0);
            Some((name, z))
        })
        .unwrap_or_else(|| ("_start".to_string(), 0));
    if let Ok(scene) = std::env::var("SIGLUS_FLOW_SCENE") {
        start_scene = scene;
        start_z = std::env::var("SIGLUS_FLOW_Z")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
    }
    eprintln!(
        "[FLOW] boot scene={start_scene} z={start_z} project={project_display}"
    );

    let scn_no = pack
        .find_scene_no(&start_scene)
        .with_context(|| format!("scene not found: {start_scene}"))?;
    let (owner, range) = pack.scn_data_shared(scn_no)?;
    let mut stream =
        SceneStream::new_shared_range_with_string_codec(owner, range, pack.string_codec)?;
    stream.jump_to_z_label(start_z as usize)?;
    let append = ctx.globals.append_dir.clone();
    ctx.install_scene_metadata(&append, &pack)?;
    ctx.screen_w = 1920;
    ctx.screen_h = 1080;
    let mut vm = SceneVm::with_config(VmConfig::from_env(), stream, ctx);
    vm.install_initial_scene_pck(pack, append);
    vm.cfg.max_steps = 1_000_000;
    // C_tnm_eng::init_global() loads global/read/config save before entering the
    // boot scene; the production host does the same.
    syscom::load_global_save(&mut vm.ctx).context("load global save")?;
    vm.restart_scene_name(&start_scene, start_z)?;

    let mut flow = HostFlow::new();

    // ---- phase 1: reach a real in-game state ------------------------------
    if entry == "load" {
        eprintln!("[FLOW] phase1 entry=load slot={entry_slot} (menu_load_slot -> request_runtime_load)");
        syscom::menu_load_slot(&mut vm.ctx, false, entry_slot);
        let mut frame = 0u32;
        while frame < total_cap {
            frame += 1;
            // The engine's load request is drained by the next executed command,
            // so keep the outer script alive by clicking when it blocks.
            if vm.is_blocked() && !flow.load_completed {
                let x = vm.ctx.screen_w.min(i32::MAX as u32) as i32 / 2;
                let y = vm.ctx.screen_h.min(i32::MAX as u32) as i32 / 2;
                inject_click(&mut vm, x, y, true, true);
            }
            if let Err(e) = step_frame(&mut vm, &mut flow) {
                eprintln!("[FLOW] phase1 load step error at frame {frame}: {e:#}");
                break;
            }
            if flow.load_completed {
                eprintln!("[FLOW] phase1 done at frame {frame}: loaded into game scene");
                break;
            }
        }
        if !flow.load_completed {
            eprintln!("[FLOW] WARNING phase1: runtime load never completed within {total_cap} frames");
        }
    } else {
        eprintln!("[FLOW] phase1 entry=boot (click through {start_scene})");
        let trace_every = env_u64("SIGLUS_FLOW_PHASE1_TRACE_EVERY", 25) as u32;
        for frame in 0..boot_frames {
            apply_actions(&mut vm, &p1_actions, frame, move_ahead, up_delay);
            if vm.is_blocked() {
                let x = vm.ctx.screen_w.min(i32::MAX as u32) as i32 / 2;
                let y = vm.ctx.screen_h.min(i32::MAX as u32) as i32 / 2;
                inject_click(&mut vm, x, y, true, true);
            }
            step_frame(&mut vm, &mut flow)?;
            if frame % trace_every == 0 {
                eprintln!(
                    "[FLOW] phase1 frame {frame} scene={:?} line={} halted={} flow={:?} active_form={:?} mwnd_open={}",
                    vm.current_scene_name(),
                    vm.current_line_no(),
                    vm.is_halted(),
                    flow.stack,
                    active_button_stage_form_id(&vm.ctx),
                    vm.ctx
                        .globals
                        .stage_forms
                        .values()
                        .flat_map(|st| st.mwnd_lists.values().flatten())
                        .filter(|m| m.open)
                        .count(),
                );
            }
            if vm.is_halted() {
                eprintln!("[FLOW] phase1: VM halted at frame {frame}");
                break;
            }
            if flow.load_completed {
                eprintln!("[FLOW] phase1: runtime load completed at boot frame {frame}");
                break;
            }
        }
    }

    // Phase 3 must observe the *menu's* load request, not the one that got us
    // into the game, so clear the entry-phase flag before opening the menu.
    flow.load_completed = false;

    // Pump a few frames so the outer game really settles into its
    // "message window open, waiting for a click" state.
    for _ in 0..8 {
        step_frame(&mut vm, &mut flow)?;
    }
    dump_objects(&mut vm, "ingame-before-menu");

    // ---- phase 2: open the configured SAVE/LOAD scene like the host -------
    // `SIGLUS_FLOW_PRE_SCENE` opens a configured scene first (for example
    // CANCEL_SCENE, which is what the player really enters with Esc/right
    // click).  Opening LOAD_SCENE from inside it reproduces the nested EXCALL
    // state: ex_call_flag is already true and the caller's objects live in the
    // EXCALL-local form.
    let pre_scene = std::env::var("SIGLUS_FLOW_PRE_SCENE").unwrap_or_default();
    if !pre_scene.is_empty() {
        let opened = open_configured_scene(&mut vm, &mut flow, &pre_scene)?;
        eprintln!("[FLOW] phase2a call_syscom_configured_scene({pre_scene}) opened={opened}");
        dump_route(&vm, "after pre scene");
        dump_objects(&mut vm, "after pre scene");
        for frame in 0..open_frames {
            step_frame(&mut vm, &mut flow)?;
            if dump_every != 0 && frame % dump_every == 0 {
                dump_objects(&mut vm, &format!("pre scene frame {frame}"));
            }
        }
        dump_route(&vm, "pre scene settled");
    }
    let key = if menu == "save" { "SAVE_SCENE" } else { "LOAD_SCENE" };
    let opened = open_configured_scene(&mut vm, &mut flow, key)?;
    eprintln!("[FLOW] phase2 call_syscom_configured_scene({key}) opened={opened}");
    if !opened {
        eprintln!("[FLOW] FATAL: {key} could not be entered");
        return Ok(());
    }
    dump_route(&vm, "after load/save scene");

    // ---- phase 3: service the EXCALL menu and click -----------------------
    for frame in 0..open_frames {
        // Mouse move precedes the press by `move_ahead` frames, release follows
        // after `up_delay`, exactly like a real click through the winit pump.
        apply_actions(&mut vm, &actions, frame, move_ahead, up_delay);
        if frame == 1 {
            dump_objects(&mut vm, "menu initial page");
        }
        step_frame(&mut vm, &mut flow)?;
        if flow.load_completed {
            eprintln!("[FLOW] RUNTIME LOAD HAPPENED at menu frame {frame}");
            dump_objects(&mut vm, &format!("after runtime load {frame}"));
            break;
        }
        if dump_every != 0 && frame % dump_every == 0 {
            dump_objects(&mut vm, &format!("menu frame {frame}"));
        }
        for af in actions.iter().map(|(f, _, _)| *f) {
            if frame == af + 20 {
                dump_objects(&mut vm, &format!("20 frames after click at {af}"));
            }
        }
    }

    dump_objects(&mut vm, "final");
    Ok(())
}
