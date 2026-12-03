#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

mod actions;
mod app;
mod app_icons;
mod assets;
mod file_transfer_window;
mod photo_transfer;
mod session_window;
mod theme;
mod typography;
mod ui;
mod window_controls;
mod work_assistant;

use std::cell::RefCell;
use std::rc::Rc;

use gpui::*;
use gpui_component::{Root, TitleBar};

use crate::actions::*;
use crate::app::{AddressBookApp, WindowRoot};

#[cfg(target_os = "windows")]
fn init_com() {
    // Initialize COM for the main thread to avoid CO_E_NOTINITIALIZED (0x80040102)
    // when gpui_windows creates window handles on background threads.
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
    }
}

fn main() {
    #[cfg(target_os = "windows")]
    init_com();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"))
                // The IMAP codec traces raw authentication frames and mailbox contents.
                .add_directive(
                    "async_imap::imap_stream=off"
                        .parse()
                        .expect("static log directive"),
                ),
        )
        .init();

    let app = gpui_platform::application().with_assets(assets::Assets);
    app.run(move |cx| {
        #[cfg(target_os = "macos")]
        macos_dock_icon::set();

        cx.on_app_quit(|_| {
            // GPUI awaits async quit hooks for only 200ms. Host workers do not
            // depend on UI dispatch, so reap them before returning this future.
            rv_registration::environment::shutdown();
            rv_registration::runner::shutdown();
            rv_business::proxy::engine::shutdown();
            async {}
        }).detach();
        gpui_component::init(cx);
        bind_keys(cx);

        let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
        let mut options = TitleBar::window_options();
        if let Some(titlebar) = options.titlebar.as_mut() {
            titlebar.title = Some("RV".into());
            titlebar.traffic_light_position = Some(point(px(9.), px(12.)));
        }
        options.window_bounds = Some(WindowBounds::Windowed(bounds));
        options.window_min_size = Some(size(px(800.), px(520.)));
        options.app_id = Some("app.rv.viewer".into());

        let connect_to = connect_target(std::env::args().skip(1));

        cx.spawn(async move |cx| {
            let slot: Rc<RefCell<Option<Entity<AddressBookApp>>>> = Rc::default();
            let handle = cx
                .open_window(options, {
                    let slot = slot.clone();
                    move |window, cx| {
                        let book = cx.new(|cx| AddressBookApp::new(window, cx));
                        *slot.borrow_mut() = Some(book.clone());
                        let shell = cx.new(|cx| WindowRoot::new(book, cx));
                        cx.new(|cx| Root::new(shell, window, cx))
                    }
                })
                .expect("open address book");
            // Connect after the address book has opened so connection status
            // and any errors are visible in the window.
            let book = slot.borrow().clone();
            if let (Some(target), Some(book)) = (connect_to, book) {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(150))
                    .await;
                let _ = handle.update(cx, |_, window, cx| {
                    book.update(cx, |app, cx| app.connect_target(&target, window, cx));
                });
            }
        })
        .detach();
    });
}

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-cmd-f", HomeFullscreen, Some("AddressBook")),
        KeyBinding::new("f11", HomeFullscreen, Some("AddressBook")),
        KeyBinding::new("cmd-n", NewConnection, Some("AddressBook")),
        KeyBinding::new("ctrl-n", NewConnection, Some("AddressBook")),
        KeyBinding::new("cmd-f", FocusSearch, Some("AddressBook")),
        KeyBinding::new("ctrl-f", FocusSearch, Some("AddressBook")),
        KeyBinding::new("cmd-l", ToggleViewMode, Some("AddressBook")),
        KeyBinding::new("ctrl-l", ToggleViewMode, Some("AddressBook")),
        KeyBinding::new("cmd-i", OpenProperties, Some("AddressBook")),
        KeyBinding::new("ctrl-i", OpenProperties, Some("AddressBook")),
        KeyBinding::new("cmd-d", DuplicateSelected, Some("AddressBook")),
        KeyBinding::new("ctrl-d", DuplicateSelected, Some("AddressBook")),
        KeyBinding::new("cmd-b", ToggleSidebar, Some("AddressBook")),
        KeyBinding::new("ctrl-b", ToggleSidebar, Some("AddressBook")),
        KeyBinding::new("cmd-,", OpenPreferences, Some("AddressBook")),
        KeyBinding::new("ctrl-,", OpenPreferences, Some("AddressBook")),
        KeyBinding::new("enter", ConnectSelected, Some("AddressBook")),
        KeyBinding::new("escape", CloseModal, Some("AddressBook")),
        KeyBinding::new("delete", DeleteSelected, Some("AddressBook")),
        KeyBinding::new("cmd-backspace", DeleteSelected, Some("AddressBook")),
        KeyBinding::new("cmd-q", QuitApp, None),
        KeyBinding::new("cmd-w", ChatClose, Some("ChatWindow")),
        KeyBinding::new("cmd-w", RegistrationClose, Some("RegistrationWindow")),
        KeyBinding::new("escape", CloseModal, Some("RegistrationWindow")),
        KeyBinding::new("cmd-shift-f", SessionFullscreen, Some("Session")),
        KeyBinding::new("cmd-shift-f", FileTransferFullscreen, Some("FileTransfer")),
        KeyBinding::new("cmd-c", AppleAccountCopyCell, Some("AppleAccounts")),
        KeyBinding::new("ctrl-c", AppleAccountCopyCell, Some("AppleAccounts")),
        KeyBinding::new("cmd-a", FileTransferSelectAll, Some("FileTransfer")),
        KeyBinding::new("ctrl-a", FileTransferSelectAll, Some("FileTransfer")),
        KeyBinding::new("cmd-v", FileTransferPaste, Some("FileTransfer")),
        KeyBinding::new("ctrl-v", FileTransferPaste, Some("FileTransfer")),
        KeyBinding::new("cmd-w", SessionClose, Some("Session")),
        KeyBinding::new("f8", SessionMenu, Some("Session")),
        KeyBinding::new("enter", AppActionActivate, Some("AppActionIcon")),
        KeyBinding::new("space", AppActionActivate, Some("AppActionIcon")),
    ]);
}

#[cfg(target_os = "macos")]
mod macos_dock_icon {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    const PNG: &[u8] = include_bytes!("../../../assets/app-icon.png");

    pub fn set() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let data = NSData::with_bytes(PNG);
        let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        unsafe {
            app.setApplicationIconImage(Some(&image));
        }
    }
}

/// `rv host[:display]` or `rv --connect host[:display]`.
fn connect_target(mut args: impl Iterator<Item = String>) -> Option<String> {
    while let Some(arg) = args.next() {
        if arg == "--connect" {
            return args.next();
        }
        if !arg.starts_with('-') {
            return Some(arg);
        }
    }
    None
}
