// SPDX-License-Identifier: GPL-3.0-or-later
//! Input: the keyboard, every callback from the UI, and a winit-level hook
//! that sees each pointer move, mouse button and drop before Slint does.
//!
//! Why the winit hook: Slint reports pointer moves only to the topmost
//! touch area, so the window-wide area went blind over buttons and tracks
//! and the bar could hide under the pointer between press and release
//! (clicks then sometimes did nothing). Geometry from the raw pointer
//! position keeps the controls up wherever the pointer is on them.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use ah_motion::omega;
use ah_video::TrackKind;
use slint::platform::Key;
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::ComponentHandle;

use crate::app::*;
use crate::settings::{PlaylistMode, ClarityPreset, PlayOrder};
use crate::trace::{enabled as tracing, trace};
use crate::{PlayerWindow, run_action};

/// Keyboard: mpv/PotPlayer-style. None = not ours (let Slint have it).
pub fn on_key(a: &mut App, ui: &PlayerWindow, text: &str, shift: bool, ctrl: bool) -> Option<Action> {
    let c = text.chars().next()?;
    let k = |key: Key| c == char::from(key);
    if tracing() {
        trace(&format!("key {:?} shift={shift} ctrl={ctrl}", c));
    }
    let step = if shift { a.settings.seek_step_small } else { a.settings.seek_step };
    if ctrl {
        return match c.to_ascii_lowercase() {
            'o' => Some(Action::OpenDialog),
            'v' => Some(Action::Paste),
            // (a list of one file has nothing to look for)
            'f' if a.playlist.items.len() > 1 => {
                a.open_find(ui);
                Some(Action::None)
            }
            ',' => Some(Action::Settings),
            // ctrl+w closes the player
            'q' | 'w' => Some(Action::Quit),
            // the sound earlier / later (mpv's own keys; delay.rs)
            '-' | '_' => {
                a.nudge_audio_delay(ui, Some(-if shift { 10.0 } else { crate::delay::STEP_MS }));
                Some(Action::None)
            }
            '=' | '+' => {
                a.nudge_audio_delay(ui, Some(if shift { 10.0 } else { crate::delay::STEP_MS }));
                Some(Action::None)
            }
            _ => None,
        };
    }
    // the announcement card: Esc is "Not now"; Enter does nothing, so no
    // key opens a page by accident
    if a.news_card_up() && k(Key::Return) {
        return Some(Action::None);
    }
    if k(Key::Escape) && a.menu.target() < 0.5 && a.news_escape(ui) {
        return Some(Action::None);
    }
    if k(Key::Escape) {
        if a.overlays_open() {
            // (a menu or a panel over the list: that first)
            a.close_panels();
        } else if a.panels_open() {
            a.close_all();
        } else if ui.window().is_fullscreen() {
            ui.window().set_fullscreen(false);
        }
        return Some(Action::None);
    }
    if k(Key::Menu) {
        // never over the announcement card
        if a.news_card_up() {
            return Some(Action::None);
        }
        let s = ui.window().size().to_logical(ui.window().scale_factor());
        a.open_menu(ui, s.width / 2.0, s.height / 2.0);
        return Some(Action::None);
    }
    if a.current.is_none() {
        return match c {
            'q' => Some(Action::Quit),
            _ => None,
        };
    }
    match c {
        ' ' => a.toggle_pause(),
        _ if k(Key::LeftArrow) => a.seek_relative(ui, -step),
        _ if k(Key::RightArrow) => a.seek_relative(ui, step),
        _ if k(Key::UpArrow) => {
            let st = a.settings.volume_step;
            a.change_volume(ui, if shift { st / 4.0 } else { st })
        }
        _ if k(Key::DownArrow) => {
            let st = a.settings.volume_step;
            a.change_volume(ui, if shift { -st / 4.0 } else { -st })
        }
        // (Shift: chapters; alone: files, always)
        _ if k(Key::PageDown) && shift => a.step_chapter(ui, true),
        _ if k(Key::PageUp) && shift => a.step_chapter(ui, false),
        _ if k(Key::PageDown) => a.next(ui, true),
        _ if k(Key::PageUp) => a.next(ui, false),
        _ if k(Key::Home) => a.start_over(ui),
        _ if k(Key::Backspace) => a.change_speed(ui, None),
        _ if k(Key::Return) => a.toggle_fullscreen(ui),
        'f' | 'F' => a.toggle_fullscreen(ui),
        'm' | 'M' => a.toggle_mute(ui),
        '.' => a.frame_step(true),
        ',' => a.frame_step(false),
        ']' => a.change_speed(ui, Some(1.1)),
        '[' => a.change_speed(ui, Some(1.0 / 1.1)),
        's' => a.screenshot(ui),
        'S' => a.save_series(ui),
        'a' | 'A' => a.part_key(ui),
        'j' | 'J' => a.cycle(ui, TrackKind::Subtitle),
        '#' => a.cycle(ui, TrackKind::Audio),
        '>' | 'n' | 'N' => a.next(ui, true),
        '<' | 'p' | 'P' => a.next(ui, false),
        'l' | 'L' => a.toggle_playlist(ui),
        // an interlaced video: the next choice (comb.rs; mpv's own key)
        'd' | 'D' => a.next_comb(ui),
        // the subtitles earlier / later (mpv's own keys; delay.rs)
        'z' | 'Z' => a.nudge_sub_delay(ui, Some(-if shift { 10.0 } else { crate::delay::STEP_MS })),
        'x' | 'X' => a.nudge_sub_delay(ui, Some(if shift { 10.0 } else { crate::delay::STEP_MS })),
        'b' | 'B' => a.toggle_bit_perfect(ui),
        // on a song C is the visualizers' (with a cover: the cover, the
        // five, the cover)
        'c' | 'C' if a.audio_only() => a.vis_next(ui),
        'c' | 'C' => {
            let p = ClarityPreset::from_index((a.clarity.index() + 1) % ClarityPreset::ALL.len() as i32);
            a.set_clarity(ui, p);
        }
        // the information card (the bar and the title have their own
        // corners)
        'i' | 'I' => {
            if a.settings.info_card == crate::settings::InfoCard::Off {
                a.show_toast(ui, "the information card is off (Settings, Controls)".into());
            } else if ui.get_pl_tall() && a.playlist_panel.target() > 0.5 {
                // one column for both: the card, unless the list was to stay
                if a.playlist_pinned || a.settings.playlist_mode == PlaylistMode::Always {
                    a.show_toast(ui, "the playlist has the information card's place · L closes it".into());
                } else {
                    a.close_ghost();
                    a.wake_card();
                }
            } else {
                a.wake_card();
            }
        }
        'T' => {
            a.run_menu(ui, MenuAct::OnTop, false);
            let on = a.settings.always_on_top;
            a.show_toast(ui, if on { "always on top".into() } else { "normal window".into() });
        }
        'q' => return Some(Action::Quit),
        _ => return None,
    }
    Some(Action::None)
}

/// Every callback from the player UI.
pub fn wire_ui(app: &Rc<RefCell<App>>, ui: &PlayerWindow) {
    // new file lengths for the playlist's rows in view: at most every
    // 250 ms, between frames
    {
        let app2 = app.clone();
        let w = ui.as_weak();
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, PL_LENGTHS_EVERY, move || {
            let Some(ui) = w.upgrade() else { return };
            if let Ok(mut a) = app2.try_borrow_mut() {
                a.pl_lengths(&ui);
            }
        });
        app.borrow_mut().pl.lengths_timer = Some(timer);
    }
    macro_rules! with {
        ($name:ident, |$a:ident, $ui:ident $(, $arg:ident : $t:ty)*| $body:block) => {{
            let app = app.clone();
            let w = ui.as_weak();
            ui.$name(move |$($arg: $t),*| {
                let Some($ui) = w.upgrade() else { return Default::default() };
                let act = {
                    let mut guard = app.borrow_mut();
                    let $a = &mut *guard;
                    $body
                };
                run_action(&app, &$ui, act);
                Default::default()
            });
        }};
    }

    with!(on_bar_hover, |a, _ui, h: bool| {
        a.bar_hovered = h;
        Action::None
    });
    with!(on_button_hover, |a, _ui, i: i32, h: bool| {
        a.hover_button(i as usize, h);
        Action::None
    });
    with!(on_button_press, |a, ui, i: i32, p: bool| {
        a.leave_find(&ui);
        trace(&format!("button {i} {}", if p { "down" } else { "up" }));
        // sink fast on press, spring back slower on release
        if p {
            a.btn_press[i as usize].spring_to(1.0, omega::PRESS);
        } else {
            a.btn_press[i as usize].spring_to(0.0, omega::RELEASE);
        }
        Action::None
    });
    with!(on_button_clicked, |a, ui, i: i32| {
        trace(&format!("button {i} clicked (bar reveal {:.2})", a.reveal_bottom.value));
        match i as usize {
            BTN_PLAY => a.toggle_pause(),
            BTN_PREV => a.next(&ui, false),
            BTN_NEXT => a.next(&ui, true),
            BTN_VOL => a.toggle_mute(&ui),
            BTN_SUBS => a.toggle_subs_panel(&ui),
            BTN_AUDIO => a.toggle_audio_panel(&ui),
            BTN_CLARITY => {
                // (it opens on its first page; closing, it stays as it is)
                if a.vis_mode() && a.clarity_panel.target() < 0.5 {
                    a.vis_page = 0;
                    a.vis_ui(&ui);
                }
                a.toggle_clarity_panel()
            }
            BTN_MORE => {
                if a.menu.target() > 0.5 {
                    a.close_panels();
                } else {
                    // the menu, opened above the more button
                    let x = ui.get_more_x() + ui.get_bs() / 2.0 - ui.get_menu_w() / 2.0;
                    let y = ui.get_bar_y();
                    a.open_menu(&ui, x, y);
                    ui.set_menu_above(true);
                }
            }
            BTN_FULL => a.toggle_fullscreen(&ui),
            BTN_SHUFFLE => a.toggle_shuffle(&ui),
            BTN_REPEAT => a.toggle_repeat(&ui),
            BTN_LIST => a.toggle_playlist(&ui),
            BTN_CHAPTERS => a.toggle_chapters_panel(&ui),
            _ => {}
        }
        Action::None
    });
    with!(on_seek_drag, |a, _ui, f: f32| {
        a.seek_drag(f);
        Action::None
    });
    with!(on_seek_release, |a, _ui, f: f32| {
        trace(&format!("seek release {f:.3}"));
        a.seek_release(f);
        Action::None
    });
    with!(on_volume_set, |a, ui, f: f32, _fin: bool| {
        let v = crate::app::volume_detent(f as f64 * a.settings.volume_cap());
        a.set_volume_target(&ui, v);
        Action::None
    });
    with!(on_volume_reset, |a, ui| {
        a.set_volume_target(&ui, 100.0);
        Action::None
    });
    {
        let app = app.clone();
        let w = ui.as_weak();
        ui.on_key(move |text, shift, ctrl, _alt| {
            let Some(ui) = w.upgrade() else { return false };
            let act = on_key(&mut app.borrow_mut(), &ui, &text, shift, ctrl);
            match act {
                Some(act) => {
                    run_action(&app, &ui, act);
                    true
                }
                None => false,
            }
        });
    }
    {
        let app = app.clone();
        let w = ui.as_weak();
        let acc = Rc::new(RefCell::new(0.0f32));
        ui.on_wheel(move |dy| {
            let Some(ui) = w.upgrade() else { return };
            // one notch = one volume step (2 % unless changed); touchpads
            // accumulate small deltas
            let mut acc = acc.borrow_mut();
            *acc += dy;
            let notches = (*acc / 40.0).trunc();
            if notches != 0.0 {
                *acc -= notches * 40.0;
                let mut a = app.borrow_mut();
                let st = a.settings.volume_step;
                a.change_volume(&ui, notches as f64 * st);
            }
        });
    }
    with!(on_video_press, |a, ui, x: f32, y: f32| {
        a.leave_find(&ui);
        trace(&format!("video press {x:.0},{y:.0}"));
        a.video_press(x, y);
        Action::None
    });
    with!(on_video_moved, |a, ui, x: f32, y: f32| {
        if a.video_moved(x, y, ui.window().is_fullscreen()) {
            // the compositor takes the button from here: no release comes
            a.button_down = false;
            a.press_on_bar = false;
            let r = ui.window().with_winit_window(|w| w.drag_window());
            trace(&format!("drag_window -> {r:?}"));
        }
        Action::None
    });
    with!(on_video_release, |a, _ui| {
        a.video_release();
        Action::None
    });
    with!(on_video_clicked, |a, ui| {
        trace("video clicked");
        a.video_clicked(&ui);
        Action::None
    });
    with!(on_video_double_clicked, |a, ui| {
        trace("video double-clicked");
        a.video_double_clicked(&ui);
        Action::None
    });
    with!(on_context_menu, |a, ui, x: f32, y: f32| {
        a.leave_find(&ui);
        a.open_menu(&ui, x, y);
        Action::None
    });
    with!(on_time_clicked, |a, ui| {
        a.toggle_remaining(&ui);
        Action::None
    });
    with!(on_clarity_pick, |a, ui, i: i32| {
        a.set_clarity(&ui, ClarityPreset::from_index(i));
        Action::None
    });
    // the visualizer's panel (in the Picture panel's place)
    with!(on_vis_pick, |a, ui, i: i32| {
        a.vis_pick(&ui, i.max(0) as usize);
        Action::None
    });
    with!(on_vis_slide, |a, ui, row: i32, v: f32, fin: bool| {
        a.vis_slide(&ui, row.max(0) as usize, v, fin);
        Action::None
    });
    with!(on_vis_option, |a, ui, row: i32, j: i32| {
        a.vis_option(&ui, row.max(0) as usize, j.max(0) as usize);
        Action::None
    });
    with!(on_vis_default, |a, ui, row: i32| {
        a.vis_default(&ui, row.max(0) as usize);
        Action::None
    });
    with!(on_vis_page_to, |a, ui, page: i32| {
        a.vis_set_page(&ui, page);
        Action::None
    });
    with!(on_vis_reset, |a, ui| {
        a.vis_reset(&ui);
        Action::None
    });
    with!(on_engine_toggled, |a, ui| {
        a.toggle_ahve(&ui);
        Action::None
    });
    with!(on_engine_option, |a, ui, row: i32, choice: i32| {
        a.engine_option(&ui, row, choice);
        Action::None
    });
    with!(on_engine_settings, |a, _ui| {
        a.close_panels();
        crate::settings_ui::start_on_engine();
        Action::Settings
    });
    with!(on_clarity_strength_set, |a, ui, v: f32, fin: bool| {
        a.set_strength(&ui, v, fin);
        Action::None
    });
    {
        // the wheel over the Sound / Subtitles panel: its rows when they are
        // more than it shows, else the volume (as over the picture)
        let app = app.clone();
        let w = ui.as_weak();
        ui.on_audio_wheel(move |dy| {
            let Some(ui) = w.upgrade() else { return };
            let scrolled = app.borrow_mut().panel_wheel(&ui, dy);
            if !scrolled {
                ui.invoke_wheel(dy);
            }
        });
    }
    with!(on_audio_activate, |a, ui, i: i32| {
        let act = a.audio_acts.get(i as usize).cloned().unwrap_or(MenuAct::None);
        let out = a.run_menu(&ui, act, true);
        a.rebuild_panel(&ui);
        out
    });
    with!(on_menu_activate, |a, ui, i: i32| {
        let act = a.menu_acts.get(i as usize).cloned().unwrap_or(MenuAct::None);
        if let MenuAct::Sub(_) = act {
            a.open_submenu(&ui, i);
            Action::None
        } else {
            a.run_menu(&ui, act, false)
        }
    });
    with!(on_menu_hi_at, |a, _ui, which: i32, i: i32| {
        a.menu_highlight(which.max(0) as usize, i);
        Action::None
    });
    with!(on_menu_hover, |a, ui, i: i32| {
        a.open_submenu(&ui, i);
        Action::None
    });
    with!(on_sub_activate, |a, ui, i: i32| {
        let act = a.sub_acts.get(i as usize).cloned().unwrap_or(MenuAct::None);
        a.run_menu(&ui, act, false)
    });
    // the list's one touch area: App tells a click from a drag at once, with
    // no Flickable holding the press back
    with!(on_playlist_pointer, |a, ui, kind: i32, x: f32, y: f32| {
        match a.pl_pointer(&ui, kind, x, y) {
            PlTap::Play(i) => {
                trace(&format!("playlist row {i} clicked"));
                a.play_index(&ui, i);
            }
            PlTap::Move(from, slot) => {
                // App reports the slot the row lands in; move_item wants the
                // insertion point in the old list
                let at = if slot > from { slot + 1 } else { slot };
                a.playlist_move(&ui, from, at);
            }
            PlTap::Menu(row, x, y) => a.open_row_menu(&ui, row, x, y),
            PlTap::None => {}
        }
        ui.window().request_redraw();
        Action::None
    });
    with!(on_playlist_wheel, |a, ui, dy: f32| {
        a.pl_wheel(&ui, dy);
        Action::None
    });
    with!(on_playlist_order_set, |a, ui, i: i32| {
        a.set_order(&ui, PlayOrder::from_index(i));
        Action::None
    });
    with!(on_playlist_pictures, |a, ui| {
        a.toggle_list_pictures(&ui);
        Action::None
    });
    with!(on_playlist_sort, |a, ui| {
        a.open_sort_menu(&ui);
        Action::None
    });
    with!(on_find_edited, |a, ui, t: slint::SharedString| {
        a.find_written(&ui, &t);
        Action::None
    });
    with!(on_find_key, |a, ui, k: i32| {
        a.find_key(&ui, k);
        ui.window().request_redraw();
        Action::None
    });
    with!(on_find_focused, |a, _ui, on: bool| {
        a.find_focus(on);
        Action::None
    });
    with!(on_playlist_pin, |a, ui| {
        if a.settings.playlist_mode == PlaylistMode::Always {
            // always shown is pinned: unpinned, it comes at the edge
            a.set_playlist_mode(PlaylistMode::Edge);
        } else {
            a.playlist_pinned = !a.playlist_pinned;
            if a.playlist_pinned {
                a.open_ghost(&ui);
                a.playlist_pinned = true;
            }
        }
        Action::None
    });
    with!(on_card_pin, |a, ui| {
        a.click_card_pin(&ui);
        Action::None
    });
    with!(on_playlist_close, |a, ui| {
        a.shut_playlist(&ui);
        Action::None
    });
    with!(on_button_alt, |a, ui, i: i32| {
        if i as usize == BTN_LIST {
            a.open_playlist_mode_menu(&ui);
        }
        Action::None
    });
    with!(on_shuffle_toggle, |a, ui| {
        a.toggle_shuffle(&ui);
        Action::None
    });
    with!(on_reshuffle, |a, ui| {
        a.set_order(&ui, PlayOrder::Shuffle);
        Action::None
    });
    with!(on_start_over, |a, ui| {
        a.start_over(&ui);
        Action::None
    });
    with!(on_audio_seg, |a, ui, i: i32, j: i32| {
        // a Delay row: −, the value (back to 0), +
        let step = match j {
            0 => Some(-crate::delay::STEP_MS),
            2 => Some(crate::delay::STEP_MS),
            _ => None,
        };
        // the subtitles panel's Size and Style tracks
        let sizes = [0.85, 1.0, 1.2, 1.4];
        match a.audio_acts.get(i as usize) {
            Some(MenuAct::AudioDelay) => {
                a.nudge_audio_delay(&ui, step);
                Action::None
            }
            Some(MenuAct::SubDelay) => {
                a.nudge_sub_delay(&ui, step);
                Action::None
            }
            Some(MenuAct::SubStyle(_)) => a.run_menu(&ui, MenuAct::SubStyle(j.max(0) as usize), true),
            _ => match sizes.get(j as usize) {
                Some(v) => a.run_menu(&ui, MenuAct::SubScale(*v), true),
                None => Action::None,
            },
        }
    });
    with!(on_playlist_hover, |a, _ui, h: bool| {
        a.pl_hovered = h;
        Action::None
    });
    with!(on_repeat_toggle, |a, ui| {
        a.toggle_repeat(&ui);
        Action::None
    });
    with!(on_open_clicked, |_a, _ui| { Action::OpenDialog });
    // news on the start screen and the announcement card
    with!(on_news_row_clicked, |a, ui, i: i32| {
        a.news_open_row(&ui, i.max(0) as usize);
        Action::None
    });
    with!(on_news_site_clicked, |a, _ui| {
        if !a.news_card_up() {
            crate::news::open_site();
        }
        Action::None
    });
    with!(on_news_why_clicked, |a, ui| {
        a.news_toggle_why(&ui);
        Action::None
    });
    with!(on_ann_link, |a, ui, i: i32| {
        a.news_card_answer(&ui, Some(i.max(0) as usize));
        Action::None
    });
    with!(on_ann_later, |a, ui| {
        a.news_card_answer(&ui, None);
        Action::None
    });
    with!(on_recent_clicked, |a, ui, i: i32| {
        if let Some(p) = a.recent_path(i as usize) {
            a.open_recent(&ui, p);
        }
        Action::None
    });
}

/// The real pointer's move (winit's CursorMoved), and a script's
/// `real-move` (the real path, under test).
pub fn cursor_moved(a: &mut App, ui: &PlayerWindow, x: f32, y: f32) {
    a.pointer_moved(ui, x, y);
    // a hidden pointer comes back on this same move (the tick in main.rs
    // hides it once the pointer rests)
    if a.cursor_applied && !a.cursor_hidden {
        a.cursor_applied = false;
        let _ = ui.window().with_winit_window(|ww| ww.set_cursor_visible(true));
    }
}

/// The real pointer leaving the window (winit's CursorLeft), and a
/// script's `real-leave`: the stored pointer and every hover flag go with
/// it, so no overlay keeps a reason the pointer took away.
pub fn cursor_left(a: &mut App, ui: &PlayerWindow) {
    a.pointer_left(ui);
}

/// A new window size (fullscreen, a drag, the compositor): the pointer's
/// stored position no longer says where it is over the window until it
/// moves again.
pub fn window_resized(a: &mut App) {
    if a.pointer_inside && !a.pointer_stale {
        a.pointer_stale = true;
        trace("pointer position unknown until it moves (the window's size changed)");
    }
}

/// The winit-level hook: pointer position for zones and controls, mouse
/// back/forward, X11 drops, and the input trace.
pub fn wire_winit(app: &Rc<RefCell<App>>, ui: &PlayerWindow) {
    let app = app.clone();
    let weak = ui.as_weak();
    let mut last_trace_move = Instant::now();
    ui.window().on_winit_window_event(move |w, ev| {
        use winit::event::{ElementState, MouseButton, WindowEvent as W};
        let Some(ui) = weak.upgrade() else { return EventResult::Propagate };
        let Ok(mut a) = app.try_borrow_mut() else { return EventResult::Propagate };
        let scale = w.scale_factor();
        match ev {
            // before Slint draws: the stall check's sign that the compositor
            // still sends frames (stall.rs)
            W::RedrawRequested => crate::stall::redraw_requested(),
            W::CursorMoved { position, .. } => {
                let (x, y) = (position.x as f32 / scale, position.y as f32 / scale);
                if a.opts.test_script.is_none() {
                    cursor_moved(&mut a, &ui, x, y);
                }
                if tracing() && last_trace_move.elapsed().as_millis() >= 100 {
                    last_trace_move = Instant::now();
                    trace(&format!(
                        "move {x:.0},{y:.0} bar={:.2} over={} panels={}",
                        a.reveal_bottom.value,
                        a.over_geom,
                        a.panels_open()
                    ));
                }
            }
            // the stored pointer and every hover flag go with it, so no
            // overlay keeps a reason the pointer took away; a test script
            // drives its own pointer and says when it leaves
            W::CursorLeft { .. } if a.opts.test_script.is_none() => cursor_left(&mut a, &ui),
            W::MouseInput { state, button, .. } => {
                let (x, y) = a.pointer;
                trace(&format!(
                    "mouse {button:?} {} at {x:.0},{y:.0} bar={:.2} over={} visible={}",
                    if *state == ElementState::Pressed { "down" } else { "up" },
                    a.reveal_bottom.value,
                    a.over_geom,
                    a.reveal_bottom.value > 0.001
                ));
                if *button == MouseButton::Left && a.opts.test_script.is_none() {
                    a.mouse_button(&ui, *state == ElementState::Pressed);
                }
                if *state == ElementState::Pressed {
                    match button {
                        MouseButton::Back => a.pending_nav.push(false),
                        MouseButton::Forward => a.pending_nav.push(true),
                        _ => {}
                    }
                }
            }
            W::MouseWheel { delta, .. } => trace(&format!("wheel {delta:?}")),
            W::DroppedFile(p) => {
                trace(&format!("x11 drop {}", p.display()));
                a.pending_drops.push(p.clone());
                a.last_drop = Instant::now();
            }
            W::HoveredFile(p) => trace(&format!("x11 drag over {}", p.display())),
            W::Focused(f) => {
                trace(&format!("focus {f}"));
                a.focused = *f;
            }
            // X11: covered or minimised (Wayland has no such event; there the
            // compositor stops the frame callbacks instead). Shown again:
            // the next refresh at once, at full rate
            W::Occluded(o) => {
                trace(&format!("occluded {o}"));
                a.occluded = *o;
                if !*o {
                    w.request_redraw();
                }
            }
            W::Resized(s) => {
                trace(&format!("resized {}x{} scale {scale}", s.width, s.height));
                window_resized(&mut a);
                App::toast_free(&ui);
                // ("Fullscreen" chosen in the menu: what still fades out of
                // it would be laid out anew for the other size, and move)
                if a.menu.target() < 0.5 {
                    a.menu.snap(0.0);
                    a.submenu.snap(0.0);
                }
            }
            // a move may put the window on another monitor (another refresh)
            W::Moved(_) => a.refresh_display_hz(&ui),
            W::ScaleFactorChanged { scale_factor, .. } => trace(&format!("scale factor {scale_factor}")),
            _ => {}
        }
        EventResult::Propagate
    });
}
