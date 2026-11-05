//! Scratch tool: does a right-click on the selection (SELBTN) screen still open
//! the system menu (save / load / config), and does the save menu keep its own
//! clicks instead of feeding them to the story choice behind it?
//!
//! ```text
//! cargo run --release --features virtual-clock --example sel_cancel_menu_repro -- \
//!     <project dir> --scan
//! cargo run --release --features virtual-clock --example sel_cancel_menu_repro -- \
//!     <project dir> --buttons <scene>
//! cargo run --release --features virtual-clock --example sel_cancel_menu_repro -- \
//!     <project dir> --rightclick <scene>
//! cargo run --release --features virtual-clock --example sel_cancel_menu_repro -- \
//!     <project dir> --save <scene>
//! ```
//!
//! The harness pumps the VM with the same proc flow the desktop host uses, stops
//! at the first story choice, right-clicks on a spot that is not a choice, and
//! reports the cancel-key guards plus the resulting `pending_proc`.
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use siglus_assets::scene_pck::ScenePck;
use siglus_scene_vm::runtime::globals::{SyscomPendingProc, SyscomPendingProcKind};
use siglus_scene_vm::runtime::input::VmMouseButton;
use siglus_scene_vm::runtime::wait::VmWait;
use siglus_scene_vm::runtime::{CommandContext, ProcKind};
use siglus_scene_vm::scene_stream::SceneStream;
use siglus_scene_vm::vm::{SceneVm, VmConfig};

const SELBTN_CODES: [i32; 5] = [76, 77, 126, 127, 128];

fn load_pack(project: &PathBuf) -> Result<ScenePck> {
    let pck_path = siglus_scene_vm::resource::find_scene_pck_path(project)?;
    let options = siglus_scene_vm::resource::load_scene_pck_decode_options(project)?;
    Ok(ScenePck::load_and_rebuild(&pck_path, &options)?)
}

fn scan(pack: &ScenePck) {
    let needles: Vec<[u8; 4]> = SELBTN_CODES
        .iter()
        .map(|c| c.to_le_bytes())
        .filter(|b| b[2] == 0 && b[3] == 0)
        .collect();
    let mut scenes: Vec<(&String, &usize)> = pack.scn_name_map.iter().collect();
    scenes.sort_by_key(|(name, _)| name.as_str());
    let mut hits_total = 0usize;
    for (name, scn_no) in scenes {
        let scn_no = *scn_no;
        let Ok(data) = pack.scn_data_slice(scn_no) else {
            continue;
        };
        let mut hits = 0usize;
        for word in data.chunks_exact(4) {
            if needles.iter().any(|n| n == word) {
                hits += 1;
            }
        }
        if hits > 0 {
            hits_total += 1;
            if hits_total <= 60 {
                println!("scene {scn_no} {name}: selbtn-word hits {hits}");
            }
        }
    }
    println!("scenes with selbtn words: {hits_total}");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcType {
    Script,
    GameTimerStart,
}

struct HostFlow {
    stack: Vec<ProcType>,
    suspended_waits: Vec<(usize, VmWait, String)>,
}

impl HostFlow {
    fn new() -> Self {
        Self {
            stack: vec![ProcType::Script],
            suspended_waits: Vec::new(),
        }
    }
}

fn ensure_requested_script_proc(vm: &mut SceneVm<'static>, flow: &mut HostFlow) {
    if vm.take_script_proc_request() {
        flow.stack.push(ProcType::Script);
    }
}

fn suspend_wait_for_syscom_excall(vm: &mut SceneVm<'static>, flow: &mut HostFlow, key: &str) {
    let depth = flow.stack.len();
    let saved = std::mem::take(&mut vm.ctx.wait);
    vm.ctx.input.use_current();
    vm.ctx.script_input.use_current();
    flow.suspended_waits.push((depth, saved, key.to_string()));
}

fn restore_wait_after_syscom_excall(vm: &mut SceneVm<'static>, flow: &mut HostFlow, depth: usize) {
    let ok = flow
        .suspended_waits
        .last()
        .map(|(d, _, _)| *d == depth)
        .unwrap_or(false);
    if !ok {
        return;
    }
    if let Some((_d, saved, key)) = flow.suspended_waits.pop() {
        println!("[FLOW] restore_wait key={key} depth={depth}");
        vm.ctx.wait = saved;
        vm.ctx.input.clear_all();
        vm.ctx.script_input.clear_all();
    }
}

fn open_configured_scene(vm: &mut SceneVm<'static>, flow: &mut HostFlow, key: &str) -> Result<bool> {
    let opened = vm.call_syscom_configured_scene(key)?;
    if opened {
        ensure_requested_script_proc(vm, flow);
        suspend_wait_for_syscom_excall(vm, flow, key);
        println!(
            "[FLOW] opened {key}: scene={:?} flow={:?}",
            vm.current_scene_name(),
            flow.stack
        );
    } else {
        println!("[FLOW] {key} not configured / could not open");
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
    println!(
        "[FLOW] consume kind={:?} warning={} scene={:?} line={} selbtn.started={}",
        proc.kind,
        proc.warning,
        vm.current_scene_name(),
        vm.current_line_no(),
        vm.ctx.globals.selbtn.started,
    );
    match proc.kind {
        SyscomPendingProcKind::OpenSyscomMenu => open_configured_scene(vm, flow, "CANCEL_SCENE"),
        SyscomPendingProcKind::OpenSave => open_configured_scene(vm, flow, "SAVE_SCENE"),
        SyscomPendingProcKind::OpenLoad => open_configured_scene(vm, flow, "LOAD_SCENE"),
        SyscomPendingProcKind::OpenConfig => open_configured_scene(vm, flow, "CONFIG_SCENE"),
        SyscomPendingProcKind::OpenConfigDialog => {
            open_configured_scene(vm, flow, "CONFIG_WINDOW_MODE_SCENE")
        }
        SyscomPendingProcKind::ReturnToSel => {
            if vm.restore_last_sel_point() {
                flow.stack.clear();
                flow.stack.push(ProcType::GameTimerStart);
                flow.stack.push(ProcType::Script);
                flow.suspended_waits.clear();
                Ok(true)
            } else {
                println!("[FLOW] BACK restore failed (no sel point)");
                Ok(false)
            }
        }
        other => {
            println!("[FLOW] unhandled consume kind={other:?}");
            Ok(false)
        }
    }
}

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
                let boundary = vm.proc_generation() != gen_before;
                let boundary_kind = vm.last_proc_kind();
                let pop_script_proc = vm.take_script_proc_pop_request();
                let halted = vm.is_halted();
                let pending = vm.ctx.globals.syscom.pending_proc.is_some();
                let blocked = if pending { false } else { vm.is_blocked() };
                ensure_requested_script_proc(vm, flow);
                if pop_script_proc {
                    let d = flow.stack.len();
                    flow.stack.pop();
                    restore_wait_after_syscom_excall(vm, flow, d);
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

fn step_frame(vm: &mut SceneVm<'static>, flow: &mut HostFlow) -> Result<()> {
    siglus_scene_vm::platform_time::advance_virtual_clock(Duration::from_millis(16));
    pump_vm(vm, flow)?;
    vm.tick_frame()?;
    if vm.ctx.globals.syscom.pending_proc.is_some() {
        consume_syscom_pending_proc(vm, flow)?;
        ensure_requested_script_proc(vm, flow);
    }
    ensure_requested_script_proc(vm, flow);
    Ok(())
}

fn selbtn_acceptable(vm: &SceneVm<'static>) -> bool {
    let sel = &vm.ctx.globals.selbtn;
    sel.started
        && sel.appear_flag
        && sel.open_anime_type == 0
        && sel.decide_anime_type == 0
        && sel.close_anime_type == 0
        && !sel.capture_now_flag
}

fn dump_cancel_guards(vm: &mut SceneVm<'static>, label: &str) {
    let blocked = vm.is_blocked();
    let syscom = &vm.ctx.globals.syscom;
    let mov = &vm.ctx.globals.mov;
    println!(
        "[guards:{label}] scene={:?} line={} syscom_menu_disable={} msg_back_open={} hide_mwnd={} ex_call_flag={} excall_ready={} mov_playing={} selbtn.started={} cancel_enable={} sync_type={} p0={} p1={} p2={} blocked={}",
        vm.current_scene_name(),
        vm.current_line_no(),
        syscom.syscom_menu_disable,
        syscom.msg_back_open,
        syscom.hide_mwnd.onoff,
        vm.ctx.excall_state.ex_call_flag,
        vm.ctx.excall_state.ready,
        mov.playing,
        vm.ctx.globals.selbtn.started,
        vm.ctx.globals.selbtn.cancel_enable,
        vm.ctx.globals.selbtn.sync_type,
        vm.ctx.globals.selbtn.processing_flag_0,
        vm.ctx.globals.selbtn.processing_flag_1,
        vm.ctx.globals.selbtn.processing_flag_2,
        blocked,
    );
}

/// A screen position that is inside no choice rect, so the release cannot be
/// owned by the choice hit-test.
fn free_spot(vm: &SceneVm<'static>) -> (i32, i32) {
    let sel = &vm.ctx.globals.selbtn;
    'outer: for y in (0..vm.ctx.screen_h).step_by(37) {
        for x in (0..vm.ctx.screen_w).step_by(53) {
            let (mx, my) = (x as i32, y as i32);
            for c in &sel.choices {
                let (x0, y0) = c.pos;
                let (w, h) = c.size;
                if mx >= x0 as i32
                    && mx < x0.saturating_add(w.max(1)) as i32
                    && my >= y0 as i32
                    && my < y0.saturating_add(h.max(1)) as i32
                {
                    continue 'outer;
                }
            }
            return (mx, my);
        }
    }
    (1, 1)
}

fn setup(project: PathBuf, scene: String) -> Result<(SceneVm<'static>, HostFlow)> {
    let pack = load_pack(&project)?;
    let scn_no = pack
        .find_scene_no(&scene)
        .with_context(|| format!("scene not found: {scene}"))?;
    let chunk = pack.scn_data_slice(scn_no)?;
    let chunk: &'static [u8] = Box::leak(chunk.to_vec().into_boxed_slice());
    let mut stream = SceneStream::new_with_string_codec(chunk, pack.string_codec)?;
    stream.jump_to_z_label(0)?;
    let mut ctx = CommandContext::new(project);
    let append = ctx.globals.append_dir.clone();
    ctx.install_scene_metadata(&append, &pack)?;
    ctx.screen_w = 1280;
    ctx.screen_h = 720;
    let mut vm = SceneVm::with_config(VmConfig::from_env(), stream, ctx);
    vm.install_initial_scene_pck(pack, append);
    vm.cfg.max_steps = 1_000_000;
    vm.restart_scene_name(&scene, 0)?;
    let flow = HostFlow::new();
    Ok((vm, flow))
}

/// Left-click through the script until the first story choice is fully open.
fn advance_to_selection(vm: &mut SceneVm<'static>, flow: &mut HostFlow) -> Result<bool> {
    for frame in 0..40_000u32 {
        step_frame(vm, flow)?;
        if frame == 60 {
            let forms: Vec<u32> = vm.ctx.globals.stage_forms.keys().copied().collect();
            let buttons = on_screen_buttons(vm);
            println!(
                "frame 60 (no choice): forms={forms:?} ids.form_global_stage={} objects={} buttons={}",
                vm.ctx.ids.form_global_stage,
                buttons.len(),
                buttons
                    .iter()
                    .map(|b| format!("{}(sys={} @{},{})", b.file, b.sys_type, b.x, b.y))
                    .collect::<Vec<_>>()
                    .join(" | ")
            );
        }
        if vm.ctx.globals.selbtn.started {
            if selbtn_acceptable(vm) {
                let texts: Vec<String> = vm
                    .ctx
                    .globals
                    .selbtn
                    .choices
                    .iter()
                    .map(|c| format!("{}:{}", c.text, c.item_type))
                    .collect();
                println!(
                    "frame {frame}: SELBTN open scene={:?} choices={texts:?}",
                    vm.current_scene_name()
                );
                return Ok(true);
            }
        } else if !vm.ctx.globals.selbtn.started && vm.ctx.globals.syscom.pending_proc.is_none() {
            if frame % 4 == 2 {
                vm.ctx.on_mouse_move(640, 660);
                vm.ctx.on_mouse_down(VmMouseButton::Left);
            }
            if frame % 4 == 3 {
                vm.ctx.on_mouse_up(VmMouseButton::Left);
            }
        }
        if vm.is_halted() {
            println!("frame {frame}: halted before a selection appeared");
            return Ok(false);
        }
    }
    println!("no SELBTN reached within budget");
    Ok(false)
}

struct FoundButton {
    file: String,
    sys_type: i64,
    x: i64,
    y: i64,
    hit: bool,
}

fn walk_buttons(vm: &SceneVm<'static>, obj: &siglus_scene_vm::runtime::globals::ObjectState, out: &mut Vec<FoundButton>) {
    if obj.used && obj.button.enabled {
        out.push(FoundButton {
            file: obj.file_name.clone().unwrap_or_default(),
            sys_type: obj.button.sys_type,
            x: obj.lookup_int_prop(&vm.ctx.ids, vm.ctx.ids.obj_x).unwrap_or(0),
            y: obj.lookup_int_prop(&vm.ctx.ids, vm.ctx.ids.obj_y).unwrap_or(0),
            hit: obj.button.hit,
        });
    }
    for child in obj.runtime.child_objects.iter() {
        walk_buttons(vm, child, out);
    }
}

fn on_screen_buttons(vm: &SceneVm<'static>) -> Vec<FoundButton> {
    let mut out = Vec::new();
    if let Some(st) = vm.ctx.globals.stage_forms.get(&vm.ctx.ids.form_global_stage) {
        for (_slot, objs) in &st.object_lists {
            for obj in objs {
                walk_buttons(vm, obj, &mut out);
            }
        }
    }
    for (form, st) in vm.ctx.globals.stage_forms.iter() {
        if *form == vm.ctx.ids.form_global_stage {
            continue;
        }
        for (_slot, objs) in &st.object_lists {
            for obj in objs {
                walk_buttons(vm, obj, &mut out);
            }
        }
    }
    out
}

/// Hover around an object origin until the button manager reports a hit, so the
/// click lands exactly where the engine's own hit-test accepts the button.
fn hit_point_for(vm: &mut SceneVm<'static>, target_x: i64, target_y: i64, sys_type: i64) -> Option<(i32, i32)> {
    for dy in (0..260i64).step_by(17) {
        for dx in (0..640i64).step_by(17) {
            let px = target_x + dx;
            let py = target_y + dy;
            if px < 0 || py < 0 || px >= vm.ctx.screen_w as i64 || py >= vm.ctx.screen_h as i64 {
                continue;
            }
            vm.ctx.on_mouse_move(px as i32, py as i32);
            if on_screen_buttons(vm)
                .iter()
                .any(|b| b.sys_type == sys_type && b.hit)
            {
                return Some((px as i32, py as i32));
            }
        }
    }
    None
}

fn syscom_name(sys_type: i64) -> &'static str {
    match sys_type {
        1 => "save",
        2 => "load",
        3 => "read_skip",
        4 => "auto_mode",
        5 => "return_sel",
        6 => "hide_mwnd",
        7 => "msg_log",
        9 => "qsave",
        10 => "qload",
        11 => "config",
        _ => "other",
    }
}

fn click_and_report(vm: &mut SceneVm<'static>, flow: &mut HostFlow, x: i32, y: i32, label: &str) -> Result<()> {
    println!("[{label}] pressing at ({x},{y})");
    vm.ctx.on_mouse_move(x, y);
    vm.ctx.on_mouse_down(VmMouseButton::Left);
    for _ in 0..3 {
        step_frame(vm, flow)?;
    }
    vm.ctx.on_mouse_up(VmMouseButton::Left);
    let pending = vm.ctx.globals.syscom.pending_proc.as_ref().map(|p| p.kind);
    println!("[{label}] after release: pending_proc={pending:?}");
    for _ in 0..120 {
        step_frame(vm, flow)?;
    }
    println!(
        "[{label}] after 120 frames: scene={:?} line={} selbtn.started={}",
        vm.current_scene_name(),
        vm.current_line_no(),
        vm.ctx.globals.selbtn.started,
    );
    Ok(())
}

/// Click every on-screen syscom button (save / load / config) while the choices
/// are displayed.  The stock Windows engine keeps that UI live on the selection
/// screen, so each click has to raise its menu.
fn run_buttons(project: PathBuf, scene: String) -> Result<()> {
    for sys_type in [1i64, 2, 11] {
        let label = syscom_name(sys_type);
        let (mut vm, mut flow) = setup(project.clone(), scene.clone())?;
        if !advance_to_selection(&mut vm, &mut flow)? {
            return Ok(());
        }
        dump_cancel_guards(&mut vm, "choice-open");
        let buttons = on_screen_buttons(&vm);
        let forms: Vec<u32> = vm.ctx.globals.stage_forms.keys().copied().collect();
        println!("forms during choice: {forms:?} form_global_stage={}", vm.ctx.ids.form_global_stage);
        println!(
            "buttons while the choice is open: {}",
            buttons
                .iter()
                .map(|b| format!("{}(sys={} @{},{})", b.file, b.sys_type, b.x, b.y))
                .collect::<Vec<_>>()
                .join(" | ")
        );
        let Some(button) = buttons.iter().find(|b| b.sys_type == sys_type) else {
            println!("[{label}] no such button on screen during the choice");
            continue;
        };
        let Some((x, y)) = hit_point_for(&mut vm, button.x, button.y, sys_type) else {
            println!("[{label}] FAIL: the button never reports a hit under the choice screen");
            continue;
        };
        click_and_report(&mut vm, &mut flow, x, y, label)?;
    }
    Ok(())
}

fn run_right_click(project: PathBuf, scene: String) -> Result<()> {
    let (mut vm, mut flow) = setup(project, scene)?;
    if !advance_to_selection(&mut vm, &mut flow)? {
        return Ok(());
    }
    dump_cancel_guards(&mut vm, "choice-open");
    let (x, y) = free_spot(&vm);
    println!("right-click at ({x},{y}) (no choice there)");
    vm.ctx.on_mouse_move(x, y);
    vm.ctx.on_mouse_down(VmMouseButton::Right);
    for _ in 0..3 {
        step_frame(&mut vm, &mut flow)?;
    }
    vm.ctx.on_mouse_up(VmMouseButton::Right);
    let pending = vm.ctx.globals.syscom.pending_proc.as_ref().map(|p| p.kind);
    println!(
        "after right-click: pending_proc={pending:?} selbtn.started={} decide_sel_no={}",
        vm.ctx.globals.selbtn.started,
        vm.ctx.globals.selbtn.decide_sel_no,
    );
    if pending.is_none() {
        println!("FAIL: the system menu did not open from the choice screen");
        return Ok(());
    }
    for _ in 0..240 {
        step_frame(&mut vm, &mut flow)?;
    }
    println!(
        "CANCEL_SCENE ran: scene={:?} line={} selbtn.started={}",
        vm.current_scene_name(),
        vm.current_line_no(),
        vm.ctx.globals.selbtn.started,
    );
    println!("PASS: the system menu opened over the choice");
    Ok(())
}

/// Open the save menu over the choice (the persistent bar's save button raises
/// `OpenSave`), then click a spot that belongs to both the save scene and a
/// story choice.  The selector must not decide while the menu EXCALL owns the
/// input; otherwise the player returns from saving with a choice already made.
fn run_save_click(project: PathBuf, scene: String) -> Result<()> {
    let (mut vm, mut flow) = setup(project, scene)?;
    if !advance_to_selection(&mut vm, &mut flow)? {
        return Ok(());
    }
    let choices: Vec<(i32, i32, String)> = vm
        .ctx
        .globals
        .selbtn
        .choices
        .iter()
        .map(|c| {
            let (x, y) = c.pos;
            let (w, h) = c.size;
            (x as i32 + w.max(1) as i32 / 2, y as i32 + h.max(1) as i32 / 2, c.text.clone())
        })
        .collect();
    println!("choice centers: {choices:?}");

    vm.ctx.globals.syscom.pending_proc = Some(SyscomPendingProc {
        kind: SyscomPendingProcKind::OpenSave,
        warning: false,
        se_play: false,
        fade_out: false,
        leave_msgbk: false,
        save_id: 0,
    });
    for _ in 0..120 {
        step_frame(&mut vm, &mut flow)?;
    }
    println!(
        "save menu: scene={:?} ex_call_flag={} ready={} selbtn.started={}",
        vm.current_scene_name(),
        vm.ctx.excall_state.ex_call_flag,
        vm.ctx.excall_state.ready,
        vm.ctx.globals.selbtn.started,
    );
    let menu_buttons = on_screen_buttons(&vm);
    println!(
        "buttons over the choice: {}",
        menu_buttons
            .iter()
            .map(|b| format!("{}(sys={} @{},{})", b.file, b.sys_type, b.x, b.y))
            .collect::<Vec<_>>()
            .join(" | ")
    );

    let &(x, y, ref text) = choices.first().context("no choices")?;
    println!("clicking over the save menu at ({x},{y}), which is also choice {text:?}");
    vm.ctx.on_mouse_move(x, y);
    vm.ctx.on_mouse_down(VmMouseButton::Left);
    for _ in 0..3 {
        step_frame(&mut vm, &mut flow)?;
    }
    vm.ctx.on_mouse_up(VmMouseButton::Left);
    for _ in 0..10 {
        step_frame(&mut vm, &mut flow)?;
    }
    println!(
        "after the click: scene={:?} selbtn.started={} decide_sel_no={} result={} pressed={:?}",
        vm.current_scene_name(),
        vm.ctx.globals.selbtn.started,
        vm.ctx.globals.selbtn.decide_sel_no,
        vm.ctx.globals.selbtn.result,
        vm.ctx.globals.selbtn.pressed_index,
    );
    if vm.ctx.globals.selbtn.decide_sel_no >= 0 {
        println!("FAIL: the menu click decided choice {}", vm.ctx.globals.selbtn.decide_sel_no);
    } else {
        println!("PASS: the menu click did not reach the story choice");
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let project = PathBuf::from(
        args.next()
            .context("usage: sel_cancel_menu_repro <project> [--scan|--scene NAME|--buttons NAME|--rightclick NAME|--save NAME]")?,
    );
    match args.next().as_deref() {
        Some("--scan") => {
            let pack = load_pack(&project)?;
            scan(&pack);
        }
        Some("--buttons") => {
            let scene = args.next().context("missing scene name")?;
            run_buttons(project, scene)?;
        }
        Some("--rightclick") => {
            let scene = args.next().context("missing scene name")?;
            run_right_click(project, scene)?;
        }
        Some("--save") => {
            let scene = args.next().context("missing scene name")?;
            run_save_click(project, scene)?;
        }
        other => anyhow::bail!("unknown mode {other:?}"),
    }
    Ok(())
}
