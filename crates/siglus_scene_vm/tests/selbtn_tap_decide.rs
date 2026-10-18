//! Regression test for Android tap handling: a selbtn choice tapped with
//! down+up delivered in the same slice (zero pumps between, like Android
//! quick taps) must decide exactly like a hold with pumps between down and
//! up. (Post-decide close animation still needs pumps in both cases.)

use siglus_scene_vm::runtime::globals::{BtnSelectChoiceState, BtnSelectRuntimeState};
use siglus_scene_vm::runtime::input::VmMouseButton;
use siglus_scene_vm::runtime::CommandContext;
use std::path::PathBuf;

fn menu_ctx() -> CommandContext {
    let mut c = CommandContext::new(PathBuf::from("."));
    let mut sel = BtnSelectRuntimeState::default();
    sel.started = true;
    sel.appear_flag = true;
    sel.processing_flag_0 = true; // sync_type 0 menu actually waiting
    sel.choices = vec![
        BtnSelectChoiceState {
            pos: (90, 90),
            size: (100, 40),
            item_type: 1, // TNM_SEL_ITEM_TYPE_ON
            text: "choice0".to_string(),
            ..Default::default()
        },
        BtnSelectChoiceState {
            pos: (90, 150),
            size: (100, 40),
            item_type: 1,
            text: "choice1".to_string(),
            ..Default::default()
        },
    ];
    c.globals.selbtn = sel;
    c.wait.wait_selbtn();
    assert!(c.wait_poll(), "menu must be waiting before tap");
    c
}

#[test]
fn selbtn_hold_with_pumps_decides() {
    let mut c = menu_ctx();
    c.on_mouse_move(140, 110);
    c.on_mouse_down(VmMouseButton::Left);
    for _ in 0..10 {
        c.input.next_frame();
    }
    c.on_mouse_up(VmMouseButton::Left);
    assert_eq!(c.globals.selbtn.result, 0);
    assert!(
        !c.globals.selbtn.started,
        "hold-release tap must decide the selbtn choice"
    );
}

#[test]
fn selbtn_quick_tap_without_pumps_decides() {
    let mut c = menu_ctx();
    c.on_mouse_move(140, 110);
    c.on_mouse_down(VmMouseButton::Left);
    // No next_frame() here: mirrors an Android quick tap where down and up
    // are delivered synchronously in the ACTION_UP handler.
    c.on_mouse_up(VmMouseButton::Left);
    assert_eq!(c.globals.selbtn.result, 0);
    assert!(
        !c.globals.selbtn.started,
        "zero-pump quick tap must decide exactly like a hold"
    );
}
