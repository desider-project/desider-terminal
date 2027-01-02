//! Desider terminal emulator.

mod config;
mod hyperlink;
mod input;
mod pty;
mod render;
mod tab;
mod terminal;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use desider::tabbar::{TabBar, TabId};
use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;

use tab::{TabActions, TabHandle};

const TERMINAL_CSS: &str = r#"
.terminal-window {
  background: rgba(0, 0, 0, 0.72);
  backdrop-filter: blur(44px);
  border-color: rgba(255, 255, 255, 0.14);
  color: #f2f2f2;
}

.terminal-window .desider-topbar {
  background: rgba(255, 255, 255, 0.06);
  border-color: rgba(255, 255, 255, 0.12);
  box-shadow: none;
}

.terminal-window .desider-window-title,
.terminal-window .desider-titlebutton {
  color: #f2f2f2;
}

.terminal-window .desider-titlebutton:hover {
  background: rgba(255, 255, 255, 0.14);
  color: #ffffff;
}

.terminal-window .desider-titlebutton.close:hover {
  background: #e81123;
  color: #ffffff;
}

.terminal-window .desider-tab {
  background: rgba(255, 255, 255, 0.06);
}

.terminal-window .desider-tab:hover {
  background: rgba(255, 255, 255, 0.14);
}

.terminal-window .desider-tab.active {
  background: rgba(255, 255, 255, 0.24);
}

.terminal-window .desider-tab-title label {
  color: #f2f2f2;
}

.terminal-window .desider-tab-close {
  color: rgba(255, 255, 255, 0.85);
}

.terminal-window .desider-tab-close:hover {
  background: rgba(255, 255, 255, 0.20);
  color: #ffffff;
}

.terminal-window .desider-tab-close:active {
  background: rgba(255, 255, 255, 0.30);
}

.terminal-window .desider-tab-add {
  color: #f2f2f2;
}

.terminal-window .desider-tab-add:hover {
  background: rgba(255, 255, 255, 0.14);
}

.terminal-window .desider-tab-add:active {
  background: rgba(255, 255, 255, 0.22);
}

.terminal-view {
  background: transparent;
}
"#;

struct AppState {
    window: glib::WeakRef<gtk::ApplicationWindow>,
    stack: gtk::Stack,
    tabbar: TabBar,
    tabs: HashMap<TabId, TabHandle>,
    order: Vec<TabId>,
    active: Option<TabId>,
    next_id: TabId,
    next_index: u32,
    actions: Option<Rc<TabActions>>,
}

fn create_tab(state: &Rc<RefCell<AppState>>) {
    let (id, index, actions, stack, tabbar) = {
        let s = state.borrow();
        if s.window.upgrade().is_none() {
            return;
        }
        let Some(actions) = s.actions.clone() else {
            return;
        };
        (
            s.next_id,
            s.next_index,
            actions,
            s.stack.clone(),
            s.tabbar.clone(),
        )
    };

    let title = format!("终端 {}", index);
    match tab::create(id, actions) {
        Ok(handle) => {
            stack.add_named(&handle.da, Some(&id.to_string()));
            let tab_id = tabbar.add_tab(&title);
            debug_assert_eq!(tab_id, id);
            {
                let mut s = state.borrow_mut();
                s.next_id += 1;
                s.next_index += 1;
                s.tabs.insert(tab_id, handle);
                s.order.push(tab_id);
            }
            activate_tab(state, tab_id);
        }
        Err(err) => {
            // No tab was added, so do not consume the id: TabBar allocates
            // ids independently and must stay in lockstep with ours.  Reuse
            // the error page if one is already present instead of stacking
            // duplicates.
            let s = state.borrow();
            if s.order.is_empty() {
                let text = format!("无法启动终端：{err}");
                if let Some(label) = s.stack.child_by_name("error") {
                    let label = label
                        .downcast::<gtk::Label>()
                        .expect("error stack page is a label");
                    label.set_text(&text);
                    s.stack.set_visible_child(&label);
                } else {
                    let label = gtk::Label::new(Some(&text));
                    label.add_css_class("desider-dialog-text");
                    label.set_margin_top(24);
                    label.set_margin_bottom(24);
                    s.stack.add_named(&label, Some("error"));
                    s.stack.set_visible_child(&label);
                }
            }
        }
    }
}

fn activate_tab(state: &Rc<RefCell<AppState>>, id: TabId) {
    let (window, stack, tabbar, da, count) = {
        let mut s = state.borrow_mut();
        let Some(handle) = s.tabs.get(&id) else {
            return;
        };
        let da = handle.da.clone();
        s.active = Some(id);
        (
            s.window.upgrade(),
            s.stack.clone(),
            s.tabbar.clone(),
            da,
            s.order.len(),
        )
    };

    tabbar.set_active(Some(id));
    stack.set_visible_child(&da);
    if let Some(window) = window {
        desider::window::set_topbar_title_visible(&window, count < 2);
    }

    let weak_da = da.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(da) = weak_da.upgrade() {
            da.grab_focus();
        }
    });
}

fn close_tab(state: &Rc<RefCell<AppState>>, id: TabId) {
    let (window, stack, tabbar, was_active, next, count, handle) = {
        let mut s = state.borrow_mut();
        let Some(handle) = s.tabs.remove(&id) else {
            return;
        };
        let was_active = s.active == Some(id);
        let pos = s.order.iter().position(|&tab| tab == id).unwrap_or(0);
        if pos < s.order.len() {
            s.order.remove(pos);
        }
        let next = if was_active {
            if s.order.is_empty() {
                None
            } else {
                Some(s.order[pos.min(s.order.len() - 1)])
            }
        } else {
            s.active
        };
        if s.active == Some(id) {
            s.active = None;
        }
        (
            s.window.upgrade(),
            s.stack.clone(),
            s.tabbar.clone(),
            was_active,
            next,
            s.order.len(),
            handle,
        )
    };

    tabbar.remove_tab(id);
    stack.remove(&handle.da);
    handle.shutdown();

    if count == 0 {
        if let Some(window) = window {
            window.close();
        }
        return;
    }
    if was_active {
        if let Some(next_id) = next {
            activate_tab(state, next_id);
            return;
        }
    }
    if let Some(window) = window {
        desider::window::set_topbar_title_visible(&window, count < 2);
    }
}

fn cycle_tab(state: &Rc<RefCell<AppState>>, delta: i32) {
    let (order, active) = {
        let s = state.borrow();
        (s.order.clone(), s.active)
    };
    if order.len() < 2 {
        return;
    }
    let current = active
        .and_then(|id| order.iter().position(|&tab| tab == id))
        .unwrap_or(0) as isize;
    let len = order.len() as isize;
    let next = order[((current + delta as isize).rem_euclid(len)) as usize];
    activate_tab(state, next);
}

fn main() {
    let app = gtk::Application::builder()
        .application_id("io.github.desider-project.terminal")
        // Do not forward launches over D-Bus to an instance in another session/display.
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();

    app.connect_activate(|app| {
        desider::theme::init();

        let (window, content) = desider::window::make_window(app, "终端");
        window.set_icon_name(Some("desider-terminal"));
        window.set_default_size(900, 600);
        window.set_size_request(480, 320);
        window.add_css_class("terminal-window");

        if let Some(display) = gtk::gdk::Display::default() {
            let provider = gtk::CssProvider::new();
            provider.load_from_data(TERMINAL_CSS);
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
        }

        // Each tab is a page in the stack; only the active page is shown.
        let stack = gtk::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);
        content.append(&stack);

        // Let the terminal content run underneath the floating topbar.
        desider::window::extend_content_under_topbar(&window);

        let tabbar = TabBar::new();
        desider::window::set_topbar_start(&window, tabbar.widget());
        desider::window::set_topbar_title_visible(&window, true);

        let state = Rc::new(RefCell::new(AppState {
            window: window.downgrade(),
            stack,
            tabbar,
            tabs: HashMap::new(),
            order: Vec::new(),
            active: None,
            next_id: 1,
            next_index: 1,
            actions: None,
        }));

        let actions = {
            let weak = Rc::downgrade(&state);
            let new_weak = weak.clone();
            let switch_weak = weak.clone();
            let close_weak = weak.clone();
            let exit_weak = weak.clone();
            let title_weak = weak;
            Rc::new(TabActions {
                new_tab: Rc::new(move || {
                    if let Some(state) = new_weak.upgrade() {
                        create_tab(&state);
                    }
                }),
                close_tab: Rc::new(move |id| {
                    if let Some(state) = close_weak.upgrade() {
                        close_tab(&state, id);
                    }
                }),
                switch_tab: Rc::new(move |delta| {
                    if let Some(state) = switch_weak.upgrade() {
                        cycle_tab(&state, delta);
                    }
                }),
                exit: Rc::new(move |id| {
                    if let Some(state) = exit_weak.upgrade() {
                        close_tab(&state, id);
                    }
                }),
                title: Rc::new(move |id, title| {
                    if let Some(state) = title_weak.upgrade() {
                        state.borrow().tabbar.set_title(id, &title);
                    }
                }),
            })
        };
        state.borrow_mut().actions = Some(actions);

        {
            let weak = Rc::downgrade(&state);
            state.borrow().tabbar.connect_add(move || {
                if let Some(state) = weak.upgrade() {
                    create_tab(&state);
                }
            });
        }
        {
            let weak = Rc::downgrade(&state);
            state.borrow().tabbar.connect_switch(move |id| {
                if let Some(state) = weak.upgrade() {
                    activate_tab(&state, id);
                }
            });
        }
        {
            let weak = Rc::downgrade(&state);
            state.borrow().tabbar.connect_close(move |id| {
                if let Some(state) = weak.upgrade() {
                    close_tab(&state, id);
                }
            });
        }

        // Release every shell when the window closes.  Holding `state` here
        // keeps the application state alive for as long as the window exists;
        // the window itself is only weakly referenced from the state.
        {
            let state = state.clone();
            window.connect_close_request(move |_| {
                let s = state.borrow();
                for handle in s.tabs.values() {
                    handle.shutdown();
                }
                glib::Propagation::Proceed
            });
        }

        window.present();
        create_tab(&state);
    });

    app.run_with_args::<&str>(&[]);
}
