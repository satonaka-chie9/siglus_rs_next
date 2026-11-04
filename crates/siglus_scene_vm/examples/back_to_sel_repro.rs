//! Scratch tool: find scenes that issue SELBTN and replay the BACK
//! (return-to-selection) flow on real game data.
//!
//! ```text
//! cargo run --release --features virtual-clock --example back_to_sel_repro -- \
//!     <project dir> --scan
//! cargo run --release --features virtual-clock --example back_to_sel_repro -- \
//!     <project dir> --scene <name>
//! cargo run --release --features virtual-clock --example back_to_sel_repro -- \
//!     <project dir> --map <map scene> [z]
//! ```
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
            println!("scene {scn_no} {name}: selbtn-word hits {hits}");
        }
    }
}

fn replay(project: PathBuf, scene: String) -> Result<()> {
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
    ctx.screen_w = 1920;
    ctx.screen_h = 1080;
    let mut vm = SceneVm::with_config(VmConfig::from_env(), stream, ctx);
    vm.install_initial_scene_pck(pack, append);
    vm.cfg.max_steps = 1_000_000;
    vm.restart_scene_name(&scene, 0)?;

    let mut sel_open_seen = false;
    let mut decided = false;
    let mut restore_checked = false;
    for frame in 0..200_000u32 {
        siglus_scene_vm::platform_time::advance_virtual_clock(Duration::from_millis(16));
        if vm.run_script_proc().is_err() {
            println!("frame {frame}: script error, stop");
            break;
        }
        if vm.tick_frame().is_err() {
            println!("frame {frame}: tick error, stop");
            break;
        }
        let sel_open = vm.ctx.globals.selbtn.started;
        if !sel_open_seen && sel_open {
            sel_open_seen = true;
            let sel = &vm.ctx.globals.selbtn;
            println!(
                "frame {frame}: SELBTN open ({} choices)",
                sel.choices.len()
            );
            for (i, c) in sel.choices.iter().enumerate() {
                println!("  choice {i}: pos={:?} size={:?} type={}", c.pos, c.size, c.item_type);
            }
        }
        if vm.is_halted() {
            println!("frame {frame}: halted scene={:?}", vm.current_scene_name());
            break;
        }
        if frame % 2000 == 0 && !sel_open_seen {
            let blocked = vm.is_blocked();
            println!(
                "frame {frame}: scene={:?} line={} blocked={blocked} wait={:?}",
                vm.current_scene_name(),
                vm.current_line_no(),
                vm.ctx.wait
            );
        }
        // Player-style auto-advance: click to dismiss message waits while no
        // SELBTN menu is open.  The down/up pair spans pumps so the input
        // edge is visible to the proc flow.
        if !sel_open_seen && frame % 4 == 2 {
            vm.ctx.on_mouse_move(960, 900);
            vm.ctx.on_mouse_down(VmMouseButton::Left);
        }
        if !sel_open_seen && frame % 4 == 3 {
            vm.ctx.on_mouse_up(VmMouseButton::Left);
        }
        if sel_open_seen && !decided {
            // The engine only hit-tests choices once the open animation has
            // settled (selbtn_accepts_input); clicking earlier is a no-op.
            let sel = &vm.ctx.globals.selbtn;
            let accepts = sel.started
                && sel.appear_flag
                && sel.open_anime_type == 0
                && sel.decide_anime_type == 0
                && sel.close_anime_type == 0
                && !sel.capture_now_flag;
            if !accepts {
                continue;
            }
            let sel = &vm.ctx.globals.selbtn;
            let Some((idx, choice)) = sel
                .choices
                .iter()
                .enumerate()
                .find(|(_, c)| c.item_type == 1)
            else {
                continue;
            };
            let (x, y) = (
                (choice.pos.0 + choice.size.0 / 2) as i32,
                (choice.pos.1 + choice.size.1 / 2) as i32,
            );
            vm.ctx.on_mouse_move(x, y);
            vm.ctx.on_mouse_down(VmMouseButton::Left);
            for _ in 0..4 {
                siglus_scene_vm::platform_time::advance_virtual_clock(Duration::from_millis(16));
                let _ = vm.run_script_proc();
                let _ = vm.tick_frame();
            }
            // software render list (no GPU in this harness) right before the
            // release decides, so the post-restore list can be compared
            let sprites = vm.ctx.render_list_with_effects();
            println!("menu-open render sprites: {}", sprites.len());
            vm.ctx.on_mouse_up(VmMouseButton::Left);
            decided = true;
            println!("frame {frame}: clicked choice {idx} at ({x},{y})");
        }
        if decided && !restore_checked {
            // let the decide commit the sel point on the next ticks
            for _ in 0..8 {
                siglus_scene_vm::platform_time::advance_virtual_clock(Duration::from_millis(16));
                let _ = vm.run_script_proc();
                let _ = vm.tick_frame();
            }
            println!("has_sel_point before BACK: {}", vm.has_sel_point());
            if !vm.has_sel_point() {
                println!("FAIL: no sel point committed after decide");
                return Ok(());
            }
            let restored = vm.restore_last_sel_point();
            let started = vm.ctx.globals.selbtn.started;
            let blocked = vm.is_blocked();
            println!("restore_last_sel_point={restored} selbtn.started={started} blocked={blocked}");
            for _ in 0..30 {
                siglus_scene_vm::platform_time::advance_virtual_clock(Duration::from_millis(16));
                let _ = vm.run_script_proc();
                let _ = vm.tick_frame();
            }
            let sprites = vm.ctx.render_list_with_effects();
            println!("post-restore render sprites: {}", sprites.len());
            restore_checked = true;
            if restored && started && blocked {
                println!("PASS: BACK re-displayed the choice menu");
            } else {
                println!("FAIL: BACK did not re-display the choice menu");
            }
            return Ok(());
        }
    }
    if !sel_open_seen {
        println!("no SELBTN reached in this scene within budget");
    }
    Ok(())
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

fn selbtn_acceptable(vm: &SceneVm<'static>) -> bool {
    let sel = &vm.ctx.globals.selbtn;
    sel.started
        && sel.appear_flag
        && sel.open_anime_type == 0
        && sel.decide_anime_type == 0
        && sel.close_anime_type == 0
        && !sel.capture_now_flag
}

fn pick_selbtn_item(
    vm: &SceneVm<'static>,
    needle: Option<&str>,
) -> Option<(usize, i32, i32, String)> {
    let sel = &vm.ctx.globals.selbtn;
    let (idx, c) = sel.choices.iter().enumerate().find(|(_, c)| {
        c.item_type == 1
            && match needle {
                Some(n) => c.text.contains(n),
                None => true,
            }
    })?;
    Some((
        idx,
        (c.pos.0 + c.size.0 / 2) as i32,
        (c.pos.1 + c.size.1 / 2) as i32,
        c.text.clone(),
    ))
}

fn advance_click(vm: &mut SceneVm<'static>, click: &mut Option<(i32, i32, u32)>) {
    if let Some((x, y, age)) = *click {
        match age {
            0 => {
                vm.ctx.on_mouse_move(x, y);
                vm.ctx.on_mouse_down(VmMouseButton::Left);
            }
            3 => vm.ctx.on_mouse_up(VmMouseButton::Left),
            6 => *click = None,
            _ => {}
        }
        if let Some((x, y, age)) = *click {
            *click = Some((x, y, age + 1));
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

fn open_configured_scene(
    vm: &mut SceneVm<'static>,
    flow: &mut HostFlow,
    key: &str,
) -> Result<bool> {
    let opened = vm.call_syscom_configured_scene(key)?;
    if opened {
        ensure_requested_script_proc(vm, flow);
        suspend_wait_for_syscom_excall(vm, flow, key);
        println!(
            "[FLOW] opened {key}: scene={:?} flow={:?}",
            vm.current_scene_name(),
            flow.stack
        );
    }
    Ok(opened)
}

fn consume_syscom_pending_proc(
    vm: &mut SceneVm<'static>,
    flow: &mut HostFlow,
) -> Result<bool> {
    let Some(proc) = vm.ctx.globals.syscom.pending_proc.take() else {
        return Ok(false);
    };
    vm.ctx.globals.syscom.menu_open = false;
    vm.ctx.globals.syscom.menu_kind = None;
    if proc.kind != SyscomPendingProcKind::MsgBack {
        vm.ctx.globals.syscom.msg_back_open = false;
    }
    println!(
        "[FLOW] consume kind={:?} warning={} scene={:?} line={}",
        proc.kind,
        proc.warning,
        vm.current_scene_name(),
        vm.current_line_no()
    );
    match proc.kind {
        SyscomPendingProcKind::OpenSyscomMenu => open_configured_scene(vm, flow, "CANCEL_SCENE"),
        SyscomPendingProcKind::ReturnToSel => {
            if vm.restore_last_sel_point() {
                // Exact mirror of bin/siglus_engine ReturnToSel handling.
                flow.stack.clear();
                flow.stack.push(ProcType::GameTimerStart);
                flow.stack.push(ProcType::Script);
                let blocked = vm.is_blocked();
                println!(
                    "[FLOW] BACK restore applied: scene={:?} line={} selbtn.started={} blocked={} suspended_waits={} has_sel_point={}",
                    vm.current_scene_name(),
                    vm.current_line_no(),
                    vm.ctx.globals.selbtn.started,
                    blocked,
                    flow.suspended_waits.len(),
                    vm.has_sel_point(),
                );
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

fn dump_buttons_and_state(vm: &SceneVm<'static>, frame: u32) {
    fn recur(vm: &SceneVm<'static>, obj: &siglus_scene_vm::runtime::globals::ObjectState, out: &mut Vec<String>) {
        if obj.used && obj.button.enabled {
            out.push(format!(
                "btn file={:?} disp={} no={} action_no={} decided={}",
                obj.file_name,
                obj.lookup_int_prop(&vm.ctx.ids, vm.ctx.ids.obj_disp).unwrap_or(0),
                obj.button.button_no,
                obj.button.action_no,
                obj.button.decided_action_scn_name,
            ));
        }
        for child in obj.runtime.child_objects.iter() {
            recur(vm, child, out);
        }
    }
    let mut lines = Vec::new();
    if let Some(st) = vm.ctx.globals.stage_forms.get(&vm.ctx.ids.form_global_stage) {
        for (_slot, objs) in &st.object_lists {
            for obj in objs {
                recur(vm, obj, &mut lines);
            }
        }
    }
    println!(
        "[{frame}] scene={:?} line={} proc={:?} menu_open={} selbtn.started={} wait_key={} msg_reveal={} msg_key={} until={} until_frame={} group_sel={:?} buttons: {}",
        vm.current_scene_name(),
        vm.current_line_no(),
        vm.last_proc_kind(),
        vm.ctx.globals.syscom.menu_open,
        vm.ctx.globals.selbtn.started,
        vm.ctx.wait.waiting_for_key,
        vm.ctx.wait.message_reveal,
        vm.ctx.globals.syscom.msg_back_open,
        vm.ctx.wait.until.is_some(),
        vm.ctx.wait.until_frame.is_some(),
        vm.ctx.globals.focused_stage_group,
        if lines.is_empty() { "none".to_string() } else { lines.join(" | ") },
    );
}

fn dump_sprites(vm: &SceneVm<'static>, label: &str) {
    let list = vm.ctx.layers.render_list();
    println!("[sprites:{label}] total={}", list.len());
    for rs in &list {
        let img = rs
            .sprite
            .image_id
            .as_ref()
            .map(|h| format!("{h:?}"))
            .unwrap_or_else(|| "-".to_string());
        println!(
            "  l{:?} s{:?} form={:?} img={img} order={}/{} vis={} a={} tr={} xy=({},{}) sc=({:.2},{:.2})",
            rs.layer_id,
            rs.sprite_id,
            rs.stage_form_id,
            rs.sorter_order,
            rs.sorter_layer,
            rs.sprite.visible,
            rs.sprite.alpha,
            rs.sprite.tr,
            rs.sprite.x,
            rs.sprite.y,
            rs.sprite.scale_x,
            rs.sprite.scale_y,
        );
    }
}

fn syscom_replay(project: PathBuf, scene: String) -> Result<()> {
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
    ctx.screen_w = 1920;
    ctx.screen_h = 1080;
    let mut vm = SceneVm::with_config(VmConfig::from_env(), stream, ctx);
    vm.install_initial_scene_pck(pack, append);
    vm.cfg.max_steps = 1_000_000;
    vm.restart_scene_name(&scene, 0)?;
    let mut flow = HostFlow::new();

    // Phase 1: decide a story SELBTN through the host-equivalent flow.
    let mut click: Option<(i32, i32, u32)> = None;
    let mut story_clicked = false;
    let mut story_done = false;
    let mut prev_started = false;
    let mut blocked_now = false;
    for frame in 0..20_000u32 {
        step_frame(&mut vm, &mut flow)?;
        blocked_now = vm.is_blocked();
        advance_click(&mut vm, &mut click);
        let started = vm.ctx.globals.selbtn.started;
        if started && !prev_started {
            let sel = &vm.ctx.globals.selbtn;
            println!(
                "phase1 SELBTN open scene={:?} choices={:?}",
                vm.current_scene_name(),
                sel.choices.iter().map(|c| c.text.clone()).collect::<Vec<_>>()
            );
        }
        prev_started = started;
        if story_clicked && frame % 2000 == 1999 {
            let sel = &vm.ctx.globals.selbtn;
            println!(
                "p1-dbg frame={frame} started={} has_sel_point={} blocked={} result={} decide_sel_no={} appear={} close_anime={}",
                sel.started,
                vm.has_sel_point(),
                blocked_now,
                sel.result,
                sel.decide_sel_no,
                sel.appear_flag,
                sel.close_anime_type,
            );
        }
        if click.is_none() && started && !story_clicked && selbtn_acceptable(&vm) {
            if let Some((idx, x, y, text)) = pick_selbtn_item(&vm, None) {
                println!("phase1: story choice #{idx} {text:?} clicked");
                story_clicked = true;
                vm.ctx.on_mouse_move(x, y);
                vm.ctx.on_mouse_down(VmMouseButton::Left);
                for _ in 0..3 {
                    step_frame(&mut vm, &mut flow)?;
                }
                vm.ctx.on_mouse_up(VmMouseButton::Left);
                for _ in 0..12 {
                    step_frame(&mut vm, &mut flow)?;
                }
                if vm.has_sel_point() {
                    println!("phase1 done: story sel point committed");
                    story_done = true;
                    break;
                }
                println!(
                    "phase1: click did not decide (has_sel_point={}, started={})",
                    vm.has_sel_point(),
                    vm.ctx.globals.selbtn.started
                );
                story_clicked = false;
            }
        }
        if story_clicked && click.is_none() && !vm.ctx.globals.selbtn.started {
            story_done = vm.has_sel_point();
            if story_done {
                println!("phase1 done at frame {frame}: story sel point committed");
                break;
            }
        }
        if click.is_none() && !started {
            if frame % 4 == 2 {
                vm.ctx.on_mouse_move(960, 900);
                vm.ctx.on_mouse_down(VmMouseButton::Left);
            }
            if frame % 4 == 3 {
                vm.ctx.on_mouse_up(VmMouseButton::Left);
            }
        }
    }
    if !story_done {
        println!("phase1 FAIL: story choice never committed");
        return Ok(());
    }

    // Play a little past the choice like a real session would.
    for frame in 0..240u32 {
        step_frame(&mut vm, &mut flow)?;
        if frame % 4 == 2 {
            vm.ctx.on_mouse_move(960, 900);
            vm.ctx.on_mouse_down(VmMouseButton::Left);
        }
        if frame % 4 == 3 {
            vm.ctx.on_mouse_up(VmMouseButton::Left);
        }
    }

    let sprites_pre_open = vm.ctx.layers.render_list().len();
    let forms_pre_open: Vec<u32> = vm.ctx.globals.stage_forms.keys().copied().collect();
    println!("pre-open forms={forms_pre_open:?} sprites={sprites_pre_open}");
    dump_sprites(&vm, "pre-open");

    // Phase 2: open the syscom menu exactly like a right-click does, let the
    // cancel scene build its stage forms, then raise RETURN_TO_SEL the way the
    // opcode does.  The harness cannot navigate the game's own cancel UI.
    if !open_configured_scene(&mut vm, &mut flow, "CANCEL_SCENE")? {
        println!("phase2 FAIL: CANCEL_SCENE could not open");
        return Ok(());
    }
    for frame in 0..240u32 {
        step_frame(&mut vm, &mut flow)?;
        if frame % 80 == 0 {
            dump_buttons_and_state(&vm, frame);
        }
    }
    let forms_menu: Vec<u32> = vm.ctx.globals.stage_forms.keys().copied().collect();
    let sprites_menu = vm.ctx.layers.render_list().len();
    println!("menu-open forms={forms_menu:?} sprites={sprites_menu}");
    dump_sprites(&vm, "menu-open");
    vm.ctx.globals.syscom.pending_proc = Some(SyscomPendingProc {
        kind: SyscomPendingProcKind::ReturnToSel,
        warning: false,
        se_play: false,
        fade_out: false,
        leave_msgbk: false,
        save_id: 0,
    });

    let mut restored = false;
    for frame in 0..300u32 {
        step_frame(&mut vm, &mut flow)?;
        if flow.stack.contains(&ProcType::GameTimerStart) {
            restored = true;
            println!("phase3: BACK consumed at frame {frame}");
            break;
        }
    }
    if !restored {
        println!("FAIL: BACK consumption never reached");
        return Ok(());
    }

    for frame in 0..600u32 {
        step_frame(&mut vm, &mut flow)?;
        if frame % 150 == 0 {
            dump_buttons_and_state(&vm, frame.saturating_add(1_000_000));
        }
    }
    let scene_name = vm.current_scene_name().map(str::to_owned);
    let started = vm.ctx.globals.selbtn.started;
    let blocked = vm.is_blocked();
    let forms_post: Vec<u32> = {
        let mut f: Vec<u32> = vm.ctx.globals.stage_forms.keys().copied().collect();
        f.sort_unstable();
        f
    };
    let sprites_post = vm.ctx.layers.render_list().len();
    let texts: Vec<String> = vm
        .ctx
        .globals
        .selbtn
        .choices
        .iter()
        .map(|c| c.text.clone())
        .collect();
    println!(
        "post-BACK: scene={scene_name:?} selbtn.started={started} blocked={blocked} choices={texts:?}"
    );
    println!("post-BACK forms={forms_post:?} sprites={sprites_post}");
    dump_sprites(&vm, "post-BACK");
    let mut forms_pre_sorted = forms_pre_open.clone();
    forms_pre_sorted.sort_unstable();
    let menu_leftovers: Vec<u32> = forms_menu
        .iter()
        .filter(|f| !forms_pre_sorted.contains(f))
        .copied()
        .collect();
    let orphan_forms = !menu_leftovers.is_empty() && {
        let mut still = false;
        for f in &menu_leftovers {
            if vm.ctx.globals.stage_forms.contains_key(f) {
                still = true;
            }
        }
        still
    };
    if started
        && scene_name.as_deref().map(|s| !s.starts_with("__sys")).unwrap_or(false)
        && !orphan_forms
    {
        println!("PASS: BACK returned to the story choice menu with no syscom residue");
    } else {
        println!(
            "FAIL: BACK did not clean up (leftovers={menu_leftovers:?} still_in_globals={orphan_forms} sprites_pre_open={sprites_pre_open} sprites_post={sprites_post})"
        );
    }
    Ok(())
}

fn find_object_pos(vm: &SceneVm<'static>, prefix: &str) -> Option<(i32, i32)> {
    fn recur(
        vm: &SceneVm<'static>,
        obj: &siglus_scene_vm::runtime::globals::ObjectState,
        prefix: &str,
    ) -> Option<(i64, i64)> {
        if obj.used
            && obj
                .file_name
                .as_deref()
                .is_some_and(|name| name.starts_with(prefix))
        {
            let x = obj.lookup_int_prop(&vm.ctx.ids, vm.ctx.ids.obj_x)?;
            let y = obj.lookup_int_prop(&vm.ctx.ids, vm.ctx.ids.obj_y)?;
            return Some((x, y));
        }
        obj.runtime
            .child_objects
            .iter()
            .find_map(|child| recur(vm, child, prefix))
    }
    for form in vm.ctx.globals.stage_forms.values() {
        for objs in form.object_lists.values() {
            for obj in objs {
                if let Some(pos) = recur(vm, obj, prefix) {
                    return Some((pos.0 as i32, pos.1 as i32));
                }
            }
        }
    }
    None
}

fn click_and_hold(
    vm: &mut SceneVm<'static>,
    flow: &mut HostFlow,
    x: i32,
    y: i32,
    hold: u32,
) -> Result<()> {
    vm.ctx.on_mouse_move(x, y);
    vm.ctx.on_mouse_down(VmMouseButton::Left);
    for _ in 0..hold {
        step_frame(vm, flow)?;
    }
    vm.ctx.on_mouse_up(VmMouseButton::Left);
    Ok(())
}

/// Replay Summer Pockets' map selection: show `99_マップ選択`'s map, pick a
/// destination, then raise BACK from the destination and check the map shows
/// up again and can be picked a second time.
fn map_replay(project: PathBuf, scene: String, z: i32) -> Result<()> {
    let pack = load_pack(&project)?;
    let scn_no = pack
        .find_scene_no(&scene)
        .with_context(|| format!("scene not found: {scene}"))?;
    let chunk = pack.scn_data_slice(scn_no)?;
    let chunk: &'static [u8] = Box::leak(chunk.to_vec().into_boxed_slice());
    let mut stream = SceneStream::new_with_string_codec(chunk, pack.string_codec)?;
    stream.jump_to_z_label(z.max(0) as usize)?;
    let mut ctx = CommandContext::new(project);
    let append = ctx.globals.append_dir.clone();
    ctx.install_scene_metadata(&append, &pack)?;
    ctx.screen_w = 1920;
    ctx.screen_h = 1080;
    let mut vm = SceneVm::with_config(VmConfig::from_env(), stream, ctx);
    vm.install_initial_scene_pck(pack, append);
    vm.cfg.max_steps = 1_000_000;
    vm.restart_scene_name(&scene, z)?;
    let mut flow = HostFlow::new();

    let mut map_ready = false;
    for frame in 0..8000u32 {
        step_frame(&mut vm, &mut flow)?;
        if vm.is_halted() {
            println!(
                "FAIL: halted at scene={:?} line={}",
                vm.current_scene_name(),
                vm.current_line_no()
            );
            return Ok(());
        }
        if vm.current_scene_name().as_deref() == Some("__sys_map")
            && vm.current_line_no() == 547
            && find_object_pos(&vm, "__sys_map_cbtn01").is_some()
        {
            map_ready = true;
            println!("frame {frame}: map selectable at line {}", vm.current_line_no());
            break;
        }
    }
    if !map_ready {
        println!(
            "FAIL: map never became selectable (scene={:?} line={})",
            vm.current_scene_name(),
            vm.current_line_no()
        );
        return Ok(());
    }

    // The map's own hit test samples the portrait at (mouse - object pos), so
    // aim at the middle of the 132x132 character button.
    let Some((cx, cy)) = find_object_pos(&vm, "__sys_map_cbtn01") else {
        println!("FAIL: __sys_map_cbtn01 not found");
        return Ok(());
    };
    let (x, y) = (cx + 66, cy + 66);
    println!("clicking cbtn01 object at ({cx},{cy}) -> ({x},{y})");
    click_and_hold(&mut vm, &mut flow, x, y, 4)?;

    let mut destination = None;
    for frame in 0..1500u32 {
        step_frame(&mut vm, &mut flow)?;
        let name = vm.current_scene_name().map(str::to_owned).unwrap_or_default();
        if name != "__sys_map" && !name.starts_with("99_マップ選択") {
            println!("frame {frame}: reached destination {name:?} line={}", vm.current_line_no());
            destination = Some(name);
            break;
        }
        if frame % 250 == 0 {
            println!("  waiting for destination: scene={name:?} line={}", vm.current_line_no());
        }
    }
    let Some(destination) = destination else {
        println!("FAIL: map click never entered a destination scene");
        return Ok(());
    };

    for _ in 0..30 {
        step_frame(&mut vm, &mut flow)?;
    }
    println!(
        "before BACK: scene={:?} line={} has_sel_point={}",
        vm.current_scene_name(),
        vm.current_line_no(),
        vm.has_sel_point()
    );
    vm.ctx.globals.syscom.pending_proc = Some(SyscomPendingProc {
        kind: SyscomPendingProcKind::ReturnToSel,
        warning: false,
        se_play: false,
        fade_out: false,
        leave_msgbk: false,
        save_id: 0,
    });

    let mut back_to_map = false;
    for frame in 0..1500u32 {
        step_frame(&mut vm, &mut flow)?;
        if vm.is_halted() {
            break;
        }
        if vm.current_scene_name().as_deref() == Some("__sys_map")
            && vm.current_line_no() == 547
            && find_object_pos(&vm, "__sys_map_cbtn01").is_some()
        {
            back_to_map = true;
            println!("frame {frame}: BACK restored the map at line {}", vm.current_line_no());
            break;
        }
    }
    if !back_to_map {
        println!(
            "FAIL: BACK did not restore the selectable map (scene={:?} line={} delta={destination:?})",
            vm.current_scene_name(),
            vm.current_line_no()
        );
        return Ok(());
    }

    // The restored map must accept a fresh pick, exactly like before BACK.
    let Some((cx, cy)) = find_object_pos(&vm, "__sys_map_cbtn01") else {
        println!("FAIL: restored map has no __sys_map_cbtn01");
        return Ok(());
    };
    click_and_hold(&mut vm, &mut flow, cx + 66, cy + 66, 4)?;
    let mut picked_again = None;
    for _ in 0..1500u32 {
        step_frame(&mut vm, &mut flow)?;
        let name = vm.current_scene_name().map(str::to_owned).unwrap_or_default();
        if name != "__sys_map" && !name.starts_with("99_マップ選択") {
            picked_again = Some(name);
            break;
        }
    }
    match picked_again {
        Some(name) if name == destination => {
            println!("PASS: BACK restored the map and it picked {name:?} again");
        }
        Some(name) => println!("PARTIAL: restored map picked {name:?} instead of {destination:?}"),
        None => println!("FAIL: restored map did not accept a pick"),
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let project = PathBuf::from(args.next().context("usage: back_to_sel_repro <project> [--scan|--scene NAME]")?);
    match args.next().as_deref() {
        Some("--scan") => {
            let pack = load_pack(&project)?;
            scan(&pack);
        }
        Some("--scene") => {
            let scene = args.next().context("missing scene name")?;
            replay(project, scene)?;
        }
        Some("--syscom") => {
            let scene = args.next().context("missing scene name")?;
            syscom_replay(project, scene)?;
        }
        Some("--map") => {
            let scene = args.next().context("missing scene name")?;
            let z: i32 = args.next().and_then(|v| v.parse().ok()).unwrap_or(10);
            map_replay(project, scene, z)?;
        }
        other => anyhow::bail!("unknown mode {other:?}"),
    }
    Ok(())
}
