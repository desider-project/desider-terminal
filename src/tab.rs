//! One terminal tab: its own PTY, vt100 state, drawing area and input.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use desider::tabbar::TabId;
use gtk4 as gtk;
use gtk4::gdk::{Key, ModifierType};
use gtk4::glib;
use gtk4::prelude::*;

use crate::input;
use crate::pty::Pty;
use crate::render;
use crate::terminal::Terminal;

use crate::config::{DEFAULT_FONT_SIZE, MAX_FONT_SIZE, MIN_FONT_SIZE};

pub struct TabActions {
    pub new_tab: Rc<dyn Fn()>,
    pub close_tab: Rc<dyn Fn(TabId)>,
    pub switch_tab: Rc<dyn Fn(i32)>,
    pub exit: Rc<dyn Fn(TabId)>,
    pub title: Rc<dyn Fn(TabId, String)>,
}

pub struct TabHandle {
    pub da: gtk::DrawingArea,
    pty: Rc<Pty>,
    watch: Rc<RefCell<Option<glib::SourceId>>>,
}

impl TabHandle {
    /// Stop the PTY and remove its main-loop watch. Idempotent.
    pub fn shutdown(&self) {
        if let Some(source) = self.watch.borrow_mut().take() {
            source.remove();
        }
        self.pty.shutdown();
    }
}

impl Drop for TabHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Start the smooth-scroll timeout only while there is actually scroll motion
/// pending. Without this the terminal would wake the main loop every frame
/// even while completely idle.
fn ensure_scroll_animation(
    da: &gtk::DrawingArea,
    term: &Rc<RefCell<Terminal>>,
    anim: &Rc<RefCell<Option<glib::SourceId>>>,
) {
    if anim.borrow().is_some() {
        return;
    }
    let term_tick = term.clone();
    let da_tick = da.clone();
    let anim_tick = anim.clone();
    let source = glib::timeout_add_local(Duration::from_millis(16), move || {
        let moving = term_tick.borrow_mut().animate_scroll(1.0 / 60.0);
        if moving {
            da_tick.queue_draw();
            glib::ControlFlow::Continue
        } else {
            anim_tick.borrow_mut().take();
            glib::ControlFlow::Break
        }
    });
    *anim.borrow_mut() = Some(source);
}

fn pos_to_cell(
    x: f64,
    y: f64,
    m: &render::Metrics,
    rows: u16,
    cols: u16,
    origin_y: f64,
) -> (u16, u16) {
    let c = ((x - render::PAD) / m.cell_w).floor();
    let r = ((y - origin_y) / m.cell_h).floor();
    let col = c.clamp(0.0, (cols.saturating_sub(1)) as f64) as u16;
    let row = r.clamp(0.0, (rows.saturating_sub(1)) as f64) as u16;
    (row, col)
}

pub fn create(id: TabId, actions: Rc<TabActions>) -> Result<TabHandle, String> {
    let pty = Rc::new(Pty::spawn(24, 80).map_err(|err| err.to_string())?);

    let title = Rc::new(RefCell::new(None::<String>));
    let term = Rc::new(RefCell::new(Terminal::new(
        pty.clone(),
        24,
        80,
        title.clone(),
    )));

    let da = gtk::DrawingArea::new();
    da.set_hexpand(true);
    da.set_vexpand(true);
    da.set_focusable(true);
    da.add_css_class("terminal-view");

    let cfg = crate::config::load();
    let font_family = Rc::new(cfg.font);
    let font_size = Rc::new(Cell::new(cfg.font_size));

    // Draw and keep the PTY size in sync with the widget size.
    {
        let term = term.clone();
        let font_family = font_family.clone();
        let font_size = font_size.clone();
        da.set_draw_func(move |da, cr, width, height| {
            if width <= 0 || height <= 0 {
                return;
            }
            let m = render::metrics(da, &font_family, font_size.get());
            let (rows, cols) = render::grid_size(width, height, &m);
            let mut t = term.borrow_mut();
            t.resize(rows, cols);
            render::draw(cr, da, &mut t, width, height, &m);
        });
    }

    let scroll_anim = Rc::new(RefCell::new(None::<glib::SourceId>));

    // Keyboard input and shortcuts.
    {
        let key_ctl = gtk::EventControllerKey::new();
        let term_key = term.clone();
        let da_key = da.clone();
        let font_key = font_size.clone();
        let actions_key = actions.clone();
        let anim_key = scroll_anim.clone();
        key_ctl.connect_key_pressed(move |_, key, _, mods| {
            let ctrl = mods.contains(ModifierType::CONTROL_MASK);
            let shift = mods.contains(ModifierType::SHIFT_MASK);

            // Tab management: Ctrl+Shift+T / W, Ctrl+PageUp / PageDown.
            if ctrl && shift && key == Key::T {
                (actions_key.new_tab)();
                return glib::Propagation::Stop;
            }
            if ctrl && shift && key == Key::W {
                (actions_key.close_tab)(id);
                return glib::Propagation::Stop;
            }
            if ctrl && key == Key::Page_Up {
                (actions_key.switch_tab)(-1);
                return glib::Propagation::Stop;
            }
            if ctrl && key == Key::Page_Down {
                (actions_key.switch_tab)(1);
                return glib::Propagation::Stop;
            }

            // Copy selection.
            if ctrl && shift && key == Key::C {
                let text = term_key.borrow().selection_text();
                if let Some(text) = text {
                    da_key.clipboard().set_text(&text);
                }
                return glib::Propagation::Stop;
            }

            // Paste clipboard.
            if ctrl && shift && key == Key::V {
                let clipboard = da_key.clipboard();
                let term = term_key.clone();
                clipboard.read_text_async(None::<&gtk::gio::Cancellable>, move |res| {
                    if let Ok(Some(text)) = res {
                        term.borrow().paste(&text);
                    }
                });
                return glib::Propagation::Stop;
            }

            // Font size: Ctrl+Shift+Plus / Minus / 0.
            if ctrl && shift {
                if key == Key::plus || key == Key::equal || key == Key::KP_Add {
                    let next = (font_key.get() + 1).min(MAX_FONT_SIZE);
                    font_key.set(next);
                    da_key.queue_draw();
                    return glib::Propagation::Stop;
                }
                if key == Key::minus || key == Key::underscore || key == Key::KP_Subtract {
                    let next = (font_key.get() - 1).max(MIN_FONT_SIZE);
                    font_key.set(next);
                    da_key.queue_draw();
                    return glib::Propagation::Stop;
                }
                if key == Key::_0 || key == Key::KP_0 || key == Key::parenright {
                    font_key.set(DEFAULT_FONT_SIZE);
                    da_key.queue_draw();
                    return glib::Propagation::Stop;
                }
            }

            // Shift+PageUp/PageDown pages smoothly through scrollback.
            if shift && key == Key::Page_Up {
                term_key.borrow_mut().scroll_page(1);
                ensure_scroll_animation(&da_key, &term_key, &anim_key);
                return glib::Propagation::Stop;
            }
            if shift && key == Key::Page_Down {
                term_key.borrow_mut().scroll_page(-1);
                ensure_scroll_animation(&da_key, &term_key, &anim_key);
                return glib::Propagation::Stop;
            }
            if shift && key == Key::Home {
                term_key.borrow_mut().scroll_to_top();
                ensure_scroll_animation(&da_key, &term_key, &anim_key);
                return glib::Propagation::Stop;
            }
            if shift && key == Key::End {
                term_key.borrow_mut().scroll_to_bottom();
                ensure_scroll_animation(&da_key, &term_key, &anim_key);
                return glib::Propagation::Stop;
            }
            if shift && key == Key::Up {
                term_key.borrow_mut().scroll_by(1);
                ensure_scroll_animation(&da_key, &term_key, &anim_key);
                return glib::Propagation::Stop;
            }
            if shift && key == Key::Down {
                term_key.borrow_mut().scroll_by(-1);
                ensure_scroll_animation(&da_key, &term_key, &anim_key);
                return glib::Propagation::Stop;
            }

            let bytes = {
                let t = term_key.borrow();
                input::key_to_bytes(key, mods, t.screen().application_cursor())
            };
            if let Some(bytes) = bytes {
                let wrote = term_key.borrow().write(&bytes).is_ok();
                if wrote {
                    let was_scrolled = {
                        let mut t = term_key.borrow_mut();
                        let was_scrolled = t.scrollback() != 0.0;
                        t.reset_scroll();
                        was_scrolled
                    };
                    if was_scrolled {
                        da_key.queue_draw();
                        ensure_scroll_animation(&da_key, &term_key, &anim_key);
                    }
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        da.add_controller(key_ctl);
    }

    // Click focuses the terminal, clears the selection, and opens URLs on Ctrl+Click.
    {
        let click = gtk::GestureClick::new();
        let da_focus = da.clone();
        let term_click = term.clone();
        let font_click = font_size.clone();
        let family_click = font_family.clone();
        click.connect_pressed(move |gesture, _, x, y| {
            da_focus.grab_focus();
            if gesture.current_event_state().contains(ModifierType::CONTROL_MASK) {
                let m = render::metrics(&da_focus, &family_click, font_click.get());
                let t = term_click.borrow();
                let (rows, cols) = t.screen().size();
                let (row, col) = pos_to_cell(x, y, &m, rows, cols, render::TOPBAR_INSET);
                if let Some(url) = crate::hyperlink::url_at(t.screen(), row, col) {
                    crate::hyperlink::open_url(&url);
                    return;
                }
            }
            term_click.borrow_mut().clear_selection();
            da_focus.queue_draw();
        });
        da.add_controller(click);
    }

    // Show pointer cursor and underline when hovering a URL with Ctrl held.
    {
        let motion = gtk::EventControllerMotion::new();
        let da_motion = da.clone();
        let term_motion = term.clone();
        let font_motion = font_size.clone();
        let family_motion = font_family.clone();
        motion.connect_motion(move |ctl, x, y| {
            let ctrl = ctl.current_event_state().contains(ModifierType::CONTROL_MASK);
            let hovered = if ctrl {
                let m = render::metrics(&da_motion, &family_motion, font_motion.get());
                let t = term_motion.borrow();
                let (rows, cols) = t.screen().size();
                let (row, col) = pos_to_cell(x, y, &m, rows, cols, render::TOPBAR_INSET);
                crate::hyperlink::url_span_at(t.screen(), row, col)
                    .map(|(r, s, e, _)| (r, s, e))
            } else {
                None
            };
            da_motion.set_cursor_from_name(Some(if hovered.is_some() { "pointer" } else { "text" }));
            let mut t = term_motion.borrow_mut();
            if t.hovered_link() != hovered {
                t.set_hovered_link(hovered);
                drop(t);
                da_motion.queue_draw();
            }
        });
        let da_leave = da.clone();
        let term_leave = term.clone();
        motion.connect_leave(move |_| {
            da_leave.set_cursor_from_name(Some("text"));
            let mut t = term_leave.borrow_mut();
            if t.hovered_link().is_some() {
                t.set_hovered_link(None);
                drop(t);
                da_leave.queue_draw();
            }
        });
        da.add_controller(motion);
    }

    // Drag selects text.
    {
        let drag = gtk::GestureDrag::new();
        let term_drag = term.clone();
        let da_drag = da.clone();
        let font_drag = font_size.clone();
        let family_drag = font_family.clone();
        let anchor = Rc::new(Cell::new((0u16, 0u16)));
        let origin = Rc::new(Cell::new((0.0f64, 0.0f64)));

        {
            let term = term_drag.clone();
            let da = da_drag.clone();
            let font_size = font_drag.clone();
            let font_family = family_drag.clone();
            let anchor = anchor.clone();
            let origin = origin.clone();
            drag.connect_drag_begin(move |_, sx, sy| {
                let m = render::metrics(&da, &font_family, font_size.get());
                let (rows, cols) = term.borrow().screen().size();
                let cell = pos_to_cell(sx, sy, &m, rows, cols, render::TOPBAR_INSET);
                anchor.set(cell);
                origin.set((sx, sy));
                term.borrow_mut().set_selection(cell, cell);
                da.queue_draw();
            });
        }
        {
            let term = term_drag.clone();
            let da = da_drag.clone();
            let font_size = font_drag.clone();
            let font_family = family_drag.clone();
            let anchor = anchor.clone();
            let origin = origin.clone();
            drag.connect_drag_update(move |_, ox, oy| {
                let m = render::metrics(&da, &font_family, font_size.get());
                let (rows, cols) = term.borrow().screen().size();
                let (sx, sy) = origin.get();
                let focus = pos_to_cell(sx + ox, sy + oy, &m, rows, cols, render::TOPBAR_INSET);
                term.borrow_mut().set_selection(anchor.get(), focus);
                da.queue_draw();
            });
        }
        da.add_controller(drag);
    }

    // Mouse wheel scrolls the scrollback.
    {
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let term_scroll = term.clone();
        let da_scroll = da.clone();
        let anim_scroll = scroll_anim.clone();
        scroll.connect_scroll(move |_, _dx, dy| {
            if dy < -0.01 {
                term_scroll.borrow_mut().scroll_by(3);
                ensure_scroll_animation(&da_scroll, &term_scroll, &anim_scroll);
                glib::Propagation::Stop
            } else if dy > 0.01 {
                term_scroll.borrow_mut().scroll_by(-3);
                ensure_scroll_animation(&da_scroll, &term_scroll, &anim_scroll);
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        da.add_controller(scroll);
    }

    // Read PTY output directly from the main loop via a GLib fd watch. This
    // is event-driven: an idle tab consumes no timers or wakeups.
    let watch = Rc::new(RefCell::new(None::<glib::SourceId>));
    {
        let term_out = term.clone();
        let da_out = da.clone();
        let pty_out = pty.clone();
        let title_out = title.clone();
        let actions_out = actions.clone();
        let watch_out = watch.clone();
        let tab_id = id;
        let mut last_title: Option<String> = None;
        let source = glib::unix_fd_add_local(
            pty.master_fd(),
            glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR,
            move |_, _| {
                let mut buf = [0u8; 8192];
                let mut dirty = false;
                let mut exited = false;
                match pty_out.read(&mut buf) {
                    Ok(0) => exited = true,
                    Ok(n) => {
                        term_out.borrow_mut().feed(&buf[..n]);
                        dirty = true;
                    }
                    Err(_) => exited = true,
                }

                if dirty {
                    let current_title = title_out.borrow().clone();
                    if current_title != last_title {
                        last_title = current_title.clone();
                        if let Some(new_title) = current_title {
                            (actions_out.title)(tab_id, new_title);
                        }
                    }
                    da_out.queue_draw();
                }
                if exited {
                    // The source is returning Break, so it removes itself;
                    // clear our handle before close_tab runs to avoid removing
                    // the currently executing source twice.
                    watch_out.borrow_mut().take();
                    (actions_out.exit)(tab_id);
                    return glib::ControlFlow::Break;
                }
                glib::ControlFlow::Continue
            },
        );
        *watch.borrow_mut() = Some(source);
    }

    Ok(TabHandle { da, pty, watch })
}
