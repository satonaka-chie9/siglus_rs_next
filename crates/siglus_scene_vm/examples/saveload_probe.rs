//! Headless probe for the script-driven save/load screens (`__sys_saveload`).
//!
//! ```text
//! cargo run --release --features virtual-clock --example saveload_probe -- \
//!     <project dir> [scene] [z]
//! ```
//!
//! Actions are read from `SIGLUS_PROBE_ACTIONS` as `frame:x:y` triples
//! (comma or space separated); each one moves the mouse and clicks.
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use siglus_assets::scene_pck::ScenePck;
use siglus_scene_vm::runtime::input::VmMouseButton;
use siglus_scene_vm::runtime::globals::ObjectState;
use siglus_scene_vm::runtime::CommandContext;
use siglus_scene_vm::scene_stream::SceneStream;
use siglus_scene_vm::vm::{SceneVm, VmConfig};

fn actions() -> Vec<(u32, i32, i32)> {
    std::env::var("SIGLUS_PROBE_ACTIONS")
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

fn object_position(vm: &SceneVm<'static>, obj: &ObjectState) -> (i64, i64) {
    let x = obj
        .lookup_int_prop(&vm.ctx.ids, vm.ctx.ids.obj_x)
        .unwrap_or(0);
    let y = obj
        .lookup_int_prop(&vm.ctx.ids, vm.ctx.ids.obj_y)
        .unwrap_or(0);
    (x, y)
}

fn dump_objects(vm: &mut SceneVm<'static>, label: &str) {
    let dump_all = std::env::var("SIGLUS_PROBE_DUMP_ALL").is_ok();
    fn recur(vm: &SceneVm<'static>, obj: &ObjectState, depth: usize, dump_all: bool) {
        if obj.used {
            let disp = obj
                .lookup_int_prop(&vm.ctx.ids, vm.ctx.ids.obj_disp)
                .unwrap_or(0);
            let (x, y) = object_position(vm, obj);
            let f = obj.runtime.prop_lists.f.clone();
            if dump_all || disp != 0 || obj.button.enabled || !f.is_empty() {
                eprintln!(
                    "{}obj file={:?} str={:?} gan={:?} thumb_no={} type={} disp={} pos={}x{} patno={} state={} hit={} pushed={} btn={} grp={} act={} sys={} sys_opt={} mode={} f={:?}",
                    "  ".repeat(depth),
                    obj.file_name,
                    obj.string_value,
                    obj.gan_file,
                    obj.thumb_save_no,
                    obj.object_type,
                    disp,
                    x,
                    y,
                    obj.lookup_int_prop(&vm.ctx.ids, vm.ctx.ids.obj_patno).unwrap_or(0),
                    obj.button.state,
                    obj.button.hit,
                    obj.button.pushed,
                    obj.button.button_no,
                    obj.button.group_no,
                    obj.button.action_no,
                    obj.button.sys_type,
                    obj.button.sys_type_opt,
                    obj.button.mode,
                    f,
                );
            }
        }
        for child in obj.runtime.child_objects.iter() {
            if child.used {
                recur(vm, child, depth + 1, dump_all);
            }
        }
    }

    eprintln!("==== dump {label} scene={:?} line={} ====", vm.current_scene_name(), vm.current_line_no());
    let mut forms: Vec<u32> = vm.ctx.globals.stage_forms.keys().copied().collect();
    forms.sort();
    for form_id in forms {
        let Some(st) = vm.ctx.globals.stage_forms.get(&form_id) else {
            continue;
        };
        eprintln!("-- stage form {form_id} --");
        eprintln!(
            "excall flag={} ready={} pending_free={} flag_204={} flag_2148={}",
            vm.ctx.excall_state.ex_call_flag,
            vm.ctx.excall_state.ready,
            vm.ctx.excall_state.pending_free,
            vm.ctx.excall_state.flag_204,
            vm.ctx.excall_state.flag_2148
        );
        let mut group_keys: Vec<i64> = st.group_lists.keys().copied().collect();
        group_keys.sort();
        for key in group_keys {
            let Some(groups) = st.group_lists.get(&key) else { continue };
            for (idx, g) in groups.iter().enumerate() {
                eprintln!(
                    "group[{key}/{idx}] started={} pause={} wait={} cancel={} hit_btn={} pushed_btn={} decided_btn={} result_btn={}",
                    g.started,
                    g.pause_flag,
                    g.wait_flag,
                    g.cancel_flag,
                    g.hit_button_no,
                    g.pushed_button_no,
                    g.decided_button_no,
                    g.result_button_no
                );
            }
        }
        let mut obj_keys: Vec<i64> = st.object_lists.keys().copied().collect();
        obj_keys.sort();
        for key in obj_keys {
            let Some(objs) = st.object_lists.get(&key) else { continue };
            eprintln!("object list key {key} count={}", objs.len());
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
    eprintln!("==== thumbs {label} ====: {thumbs:?}");
}

fn dump_drawn_images(vm: &mut SceneVm<'static>, label: &str) {
    let frame = vm.ctx.render_frame_with_effects();
    eprintln!("==== images {label} ====");
    let mut seen = Vec::new();
    for item in &frame.sprites {
        let sprite = &item.sprite;
        if !sprite.visible {
            continue;
        }
        let Some(handle) = sprite.image_id.as_ref() else {
            continue;
        };
        let info = vm.ctx.images.debug_image_info(handle);
        let path = info
            .and_then(|i| i.source_path)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let size = vm
            .ctx
            .images
            .get(handle)
            .map(|i| (i.width, i.height))
            .unwrap_or((0, 0));
        let line = format!(
            "drawn {}x{} at {}x{} order={} alpha={} src={}",
            size.0, size.1, sprite.x, sprite.y, sprite.order, sprite.alpha, path
        );
        if !seen.contains(&line) {
            seen.push(line);
        }
    }
    for line in seen {
        eprintln!("{line}");
    }
}

fn main() -> Result<()> {
    env_logger::init();
    let mut args = std::env::args().skip(1);
    let project = PathBuf::from(
        args.next()
            .context("usage: saveload_probe <project> [scene] [z]")?,
    );
    let scene = args.next().unwrap_or_else(|| "__sys_saveload".to_string());
    let z: i32 = args
        .next()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let frames: u32 = std::env::var("SIGLUS_PROBE_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(400);
    let dump_every: u32 = std::env::var("SIGLUS_PROBE_DUMP_EVERY")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let release_delay: u32 = std::env::var("SIGLUS_PROBE_ACTION_RELEASE_DELAY")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let actions = actions();

    let pck_path = siglus_scene_vm::resource::find_scene_pck_path(&project)?;
    let options = siglus_scene_vm::resource::load_scene_pck_decode_options(&project)?;
    let pack = ScenePck::load_lazy(&pck_path, &options)?;
    let scn_no = pack
        .find_scene_no(&scene)
        .with_context(|| format!("scene not found: {scene}"))?;
    let (owner, range) = pack.scn_data_shared(scn_no)?;
    let mut stream = SceneStream::new_shared_range_with_string_codec(owner, range, pack.string_codec)?;
    stream.jump_to_z_label(z as usize)?;
    let mut ctx = CommandContext::new(project);
    let append = ctx.globals.append_dir.clone();
    ctx.install_scene_metadata(&append, &pack)?;
    ctx.screen_w = 1920;
    ctx.screen_h = 1080;
    let mut vm = SceneVm::with_config(VmConfig::from_env(), stream, ctx);
    vm.install_initial_scene_pck(pack, append);
    vm.cfg.max_steps = 1_000_000;
    vm.restart_scene_name(&scene, z)?;
    // The host enters __sys_saveload through farcall_scene_name_ex(.., ex_call=true)
    // from Gameexe's #SAVE_SCENE/#LOAD_SCENE. restart_scene_name cannot express that,
    // so reproduce the flag here.
    if std::env::var("SIGLUS_PROBE_EXCALL").is_ok() {
        vm.ctx.excall_state.ex_call_flag = true;
    }

    dump_objects(&mut vm, "startup");
    for frame in 0..frames {
        siglus_scene_vm::platform_time::advance_virtual_clock(Duration::from_millis(16));
        if let Err(e) = vm.process_pending_button_actions() {
            eprintln!("frame {frame} button action error: {e:#}");
        }
        if let Err(e) = vm.run_script_proc() {
            eprintln!("frame {frame} script error: {e:#}");
        }
        if let Err(e) = vm.tick_frame() {
            eprintln!("frame {frame} tick error: {e:#}");
        }
        if let Some((_, x, y)) = actions.iter().find(|(f, _, _)| *f == frame) {
            vm.ctx.on_mouse_move(*x, *y);
            vm.ctx.on_mouse_down(VmMouseButton::Left);
            if release_delay == 0 {
                vm.ctx.on_mouse_up(VmMouseButton::Left);
            }
            eprintln!("frame {frame} click at {x},{y}");
        }
        if release_delay > 0
            && let Some((_, x, y)) = actions
                .iter()
                .find(|(f, _, _)| f.saturating_add(release_delay) == frame)
        {
            vm.ctx.on_mouse_move(*x, *y);
            vm.ctx.on_mouse_up(VmMouseButton::Left);
        }
        if dump_every != 0 && frame % dump_every == 0 {
            dump_objects(&mut vm, &format!("frame {frame}"));
        }
        for (f, _, _) in &actions {
            if frame == f + 30 || frame == frames.saturating_sub(1) {
                dump_objects(&mut vm, &format!("after click at {f}"));
                dump_drawn_images(&mut vm, &format!("frame {frame}"));
                if let Ok(dir) = std::env::var("SIGLUS_PROBE_PNG_DIR")
                    && let Ok(img) = vm.ctx.capture_frame_rgba()
                {
                    let path = format!("{dir}/frame_{frame:05}.png");
                    let _ = image::save_buffer(
                        &path,
                        &img.rgba,
                        img.width,
                        img.height,
                        image::ColorType::Rgba8,
                    );
                    eprintln!("wrote {path}");
                }
            }
        }
    }
    dump_objects(&mut vm, "final");
    dump_drawn_images(&mut vm, "final");
    Ok(())
}
