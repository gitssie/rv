use super::{AddressBookApp, Modal, ViewMode, WindowRoot};
use crate::actions::*;
use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, point, px, size};
use gpui_component::Root;
use rv_core::{
    AddressBook, ClipboardMode, ConnectRequest, Connection, LocalCursorMode, TransferFolders,
};
use tempfile::TempDir;

pub(super) fn setup(
    cx: &mut TestAppContext,
    connections: Vec<Connection>,
) -> (Entity<AddressBookApp>, &mut VisualTestContext, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut book = AddressBook::load(rv_core::StorePaths::in_dir(dir.path().into())).unwrap();
    for connection in connections {
        book.upsert(connection);
    }
    book.save().unwrap();
    cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_reduce_motion(true);
        crate::bind_keys(cx);
    });
    let mut entity = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let app = cx.new(|cx| AddressBookApp::with_book(book, false, "Ready".into(), window, cx));
        entity = Some(app.clone());
        let shell = cx.new(|cx| WindowRoot::new(app, cx));
        Root::new(shell, window, cx)
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    (entity.unwrap(), cx, dir)
}

pub(super) fn click(cx: &mut VisualTestContext, selector: &str) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = cx
        .debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
        .unwrap_or_else(|| panic!("button must be rendered: {selector}"));
    assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn home_actions_share_window_titlebar_without_a_second_toolbar(cx: &mut TestAppContext) {
    let (app, cx, _dir) = setup(cx, vec![]);
    for width in [1100., 800.] {
        cx.simulate_resize(size(px(width), px(720.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let toolbar = cx.debug_bounds("management-toolbar").unwrap();
        let content = cx.debug_bounds("home-content").unwrap();
        assert_eq!(toolbar.top(), px(0.));
        // TitleBar reserves its bottom pixel for the window separator.
        assert_eq!(toolbar.size.height, crate::theme::toolbar_height() - px(1.));
        assert_eq!(content.top(), crate::theme::toolbar_height());
        for selector in [
            "sidebar-toggle",
            "chat-open",
            "view-grid",
            "management-settings",
            "apple-accounts-open",
        ] {
            let button = cx.debug_bounds(selector).unwrap();
            assert!(button.top() >= toolbar.top() && button.bottom() <= toolbar.bottom());
            assert!(button.left() >= toolbar.left() && button.right() <= toolbar.right());
        }
    }
    click(cx, "chat-open");
    cx.run_until_parked();
    let chat = app.read_with(cx, |app, _| app.chat.window.expect("chat window"));
    let main = cx.update(|window, _| window.window_handle().window_id());
    assert_ne!(chat.window_id(), main);
    chat.update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    click(cx, "sidebar-toggle");
    app.read_with(cx, |app, _| assert!(app.collapsed));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(cx.debug_bounds("home-content").unwrap().left(), px(0.));
    assert!(cx.debug_bounds("management-new").is_none());
    click(cx, "sidebar-toggle");
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        cx.debug_bounds("home-content").unwrap().left(),
        crate::theme::sidebar_width()
    );
    assert!(cx.debug_bounds("management-new").is_some());
}

#[gpui::test]
fn transfer_folders_are_saved_with_the_connection(cx: &mut TestAppContext) {
    let connection = Connection::new("Office", "example.test", 5900);
    let id = connection.id;
    let (app, cx, dir) = setup(cx, vec![connection]);
    let folders = TransferFolders {
        local: Some("/tmp/rv-last-folder".into()),
        remote: Some("/remote/work".into()),
        photo_mode: true,
    };
    app.update(cx, |app, cx| {
        app.remember_transfer_folders(id, folders.clone(), cx)
    });
    let reloaded = AddressBook::load(rv_core::StorePaths::in_dir(dir.path().into())).unwrap();
    assert_eq!(reloaded.get(id).unwrap().transfer_folders, folders);
}

#[gpui::test]
fn offscreen_app_shortcuts_save_per_connection_and_preserve_empty(cx: &mut TestAppContext) {
    let first = Connection::new("First", "first.test", 5900);
    let second = Connection::new("Second", "second.test", 5900);
    let first_id = first.id;
    let second_id = second.id;
    let (app, cx, dir) = setup(cx, vec![first, second]);
    let mut favorites = rv_core::default_app_shortcuts();
    favorites.reverse();
    app.update(cx, |app, cx| {
        app.remember_app_shortcuts(first_id, favorites.clone(), cx)
            .unwrap()
    });
    let reload = || AddressBook::load(rv_core::StorePaths::in_dir(dir.path().into())).unwrap();
    assert_eq!(reload().get(first_id).unwrap().app_shortcuts, favorites);
    assert_eq!(
        reload().get(second_id).unwrap().app_shortcuts,
        rv_core::default_app_shortcuts()
    );
    app.update(cx, |app, cx| {
        app.remember_app_shortcuts(first_id, vec![], cx).unwrap()
    });
    assert!(reload().get(first_id).unwrap().app_shortcuts.is_empty());
    app.update(cx, |app, cx| {
        app.read_only = true;
        assert!(
            app.remember_app_shortcuts(first_id, favorites.clone(), cx)
                .is_err()
        );
    });
    assert!(reload().get(first_id).unwrap().app_shortcuts.is_empty());
}

#[gpui::test]
fn environment_apps_persist_separately_from_launch_shortcuts(cx: &mut TestAppContext) {
    let first = Connection::new("First", "first.test", 5900);
    let second = Connection::new("Second", "second.test", 5900);
    let first_id = first.id;
    let second_id = second.id;
    let (app, cx, dir) = setup(cx, vec![first, second]);
    let environment = vec![rv_core::AppShortcut {
        bundle_id: "fr.vinted".into(),
        name: "Vinted".into(),
    }];
    app.update(cx, |app, cx| {
        app.remember_environment_apps(first_id, environment.clone(), cx)
            .unwrap()
    });
    let reload = || AddressBook::load(rv_core::StorePaths::in_dir(dir.path().into())).unwrap();
    assert_eq!(
        reload().get(first_id).unwrap().environment_apps,
        environment
    );
    assert!(reload().get(second_id).unwrap().environment_apps.is_empty());
    assert_eq!(
        reload().get(first_id).unwrap().app_shortcuts,
        rv_core::default_app_shortcuts()
    );
    app.update(cx, |app, cx| {
        app.remember_app_shortcuts(first_id, vec![], cx).unwrap()
    });
    assert_eq!(
        reload().get(first_id).unwrap().environment_apps,
        environment
    );
}

#[gpui::test]
fn offscreen_save_connection_persists_form_and_clears_password(cx: &mut TestAppContext) {
    let (app, cx, dir) = setup(cx, vec![]);
    cx.simulate_keystrokes("ctrl-n");
    app.update(cx, |app, cx| {
        assert!(matches!(app.modal, Modal::Connection));
        app.remember_password = false;
        cx.notify();
    });
    cx.simulate_input("example.test:2");
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.zxtouch_port_input
                .update(cx, |input, cx| input.set_value("6008", window, cx));
            app.name_input
                .update(cx, |input, cx| input.set_value("Office", window, cx));
            app.username_input
                .update(cx, |input, cx| input.set_value("  mac-user  ", window, cx));
            app.labels_input.update(cx, |input, cx| {
                input.set_value("work, lab, work", window, cx)
            });
            app.password_input.update(cx, |input, cx| {
                input.set_value("temporary test password", window, cx)
            });
        });
    });
    click(cx, "modal-save");
    app.read_with(cx, |app, cx| {
        assert!(matches!(app.modal, Modal::None));
        assert!(!app.credential_busy);
        assert!(app.password_input.read(cx).unmask_value().is_empty());
    });
    let book = AddressBook::load(rv_core::StorePaths::in_dir(dir.path().into())).unwrap();
    let saved = &book.connections()[0];
    assert_eq!(
        (saved.name.as_str(), saved.host.as_str(), saved.port),
        ("Office", "example.test", 5902)
    );
    assert_eq!(saved.zxtouch_port, Some(6008));
    assert_eq!(
        ConnectRequest::from_connection(saved, None).zxtouch_port,
        Some(6008)
    );
    assert_eq!(saved.username.as_deref(), Some("mac-user"));
    assert_eq!(
        ConnectRequest::from_connection(saved, None).username,
        saved.username
    );
    assert_eq!(saved.labels, ["lab", "work"]);
    assert!(!saved.remember_password);
    assert!(saved.last_connected.is_none());
}

#[gpui::test]
fn offscreen_invalid_server_keeps_editor_open(cx: &mut TestAppContext) {
    let (app, cx, _dir) = setup(cx, vec![]);
    cx.simulate_keystrokes("ctrl-n");
    click(cx, "modal-connect");
    app.read_with(cx, |app, _| {
        assert!(matches!(app.modal, Modal::Connection));
        assert!(!app.credential_busy);
        assert!(app.book.connections().is_empty());
        assert!(
            app.connection_error
                .as_ref()
                .is_some_and(|error| !error.is_empty())
        );
    });
}

#[gpui::test]
fn offscreen_local_cursor_mode_cycles_and_persists(cx: &mut TestAppContext) {
    let (app, cx, dir) = setup(cx, vec![]);
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("example.test");
    app.read_with(cx, |app, _| {
        assert_eq!(app.local_cursor_mode, LocalCursorMode::Automatic)
    });
    click(cx, "cursor-mode");
    app.read_with(cx, |app, _| {
        assert_eq!(app.local_cursor_mode, LocalCursorMode::Show)
    });
    click(cx, "modal-save");
    let book = AddressBook::load(rv_core::StorePaths::in_dir(dir.path().into())).unwrap();
    let saved = &book.connections()[0];
    assert_eq!(saved.local_cursor, LocalCursorMode::Show);
    assert_eq!(
        ConnectRequest::from_connection(saved, None).local_cursor,
        LocalCursorMode::Show
    );
}

#[gpui::test]
fn offscreen_clipboard_mode_has_two_choices_and_persists(cx: &mut TestAppContext) {
    let (app, cx, dir) = setup(cx, vec![]);
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("example.test");
    app.read_with(cx, |app, _| {
        assert_eq!(app.clipboard_mode, ClipboardMode::Utf8)
    });
    click(cx, "clipboard-mode");
    app.read_with(cx, |app, _| {
        assert_eq!(app.clipboard_mode, ClipboardMode::Latin1)
    });
    click(cx, "clipboard-mode");
    app.read_with(cx, |app, _| {
        assert_eq!(app.clipboard_mode, ClipboardMode::Utf8)
    });
    click(cx, "clipboard-mode");
    click(cx, "modal-save");
    let book = AddressBook::load(rv_core::StorePaths::in_dir(dir.path().into())).unwrap();
    let saved = &book.connections()[0];
    assert_eq!(saved.clipboard, ClipboardMode::Latin1);
    assert_eq!(
        ConnectRequest::from_connection(saved, None).clipboard,
        ClipboardMode::Latin1
    );
}

#[gpui::test]
fn offscreen_connection_modal_stays_within_minimum_window_height(cx: &mut TestAppContext) {
    let (_app, cx, _dir) = setup(cx, vec![]);
    cx.simulate_resize(size(px(800.), px(520.)));
    cx.simulate_keystrokes("ctrl-n");
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = cx
        .debug_bounds("modal-save")
        .expect("connection modal must be rendered");
    assert!(bounds.origin.y >= px(0.));
    assert!(bounds.bottom() <= px(520.));
}

#[gpui::test]
fn chat_dialog_fits_minimum_window(cx: &mut TestAppContext) {
    let (_app, cx, _dir) = setup(cx, vec![]);
    cx.simulate_resize(size(px(800.), px(520.)));
    click(cx, "chat-open");
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = cx.debug_bounds("chat-panel").unwrap();
    assert!(bounds.left() >= px(0.) && bounds.right() <= px(800.));
    assert!(bounds.top() >= px(0.) && bounds.bottom() <= px(520.));
}

#[gpui::test]
fn offscreen_busy_editor_blocks_buttons_and_duplicate_actions(cx: &mut TestAppContext) {
    let (app, cx, _dir) = setup(cx, vec![]);
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("example.test");
    app.update(cx, |app, cx| {
        app.credential_busy = true;
        app.status = "Loading saved password…".into();
        cx.notify();
    });
    for selector in ["modal-save", "modal-connect", "modal-cancel"] {
        click(cx, selector);
    }
    cx.dispatch_action(NewConnection);
    cx.dispatch_action(CloseModal);
    app.read_with(cx, |app, cx| {
        assert!(app.credential_busy);
        assert!(matches!(app.modal, Modal::Connection));
        assert!(app.book.connections().is_empty());
        assert_eq!(app.server_input.read(cx).value().as_ref(), "example.test");
        assert_eq!(app.status.as_ref(), "Loading saved password…");
    });
    app.update(cx, |app, cx| {
        app.credential_busy = false;
        cx.notify();
    });
    click(cx, "modal-cancel");
    app.read_with(cx, |app, _| assert!(matches!(app.modal, Modal::None)));
}

#[gpui::test]
fn offscreen_properties_save_preserves_remembered_password_setting(cx: &mut TestAppContext) {
    let mut connection = Connection::new("Office", "example.test", 5900);
    connection.remember_password = true;
    connection.username = Some("mac-user".into());
    let id = connection.id;
    let (app, cx, dir) = setup(cx, vec![connection]);
    app.update(cx, |app, _| app.selected = Some(id));
    cx.dispatch_action(OpenProperties);
    app.read_with(cx, |app, cx| {
        assert_eq!(app.editing, Some(id));
        assert_eq!(app.username_input.read(cx).value().as_ref(), "mac-user");
        assert!(app.remember_password);
        assert!(app.password_input.read(cx).unmask_value().is_empty());
    });
    click(cx, "modal-save");
    app.read_with(cx, |app, _| assert!(matches!(app.modal, Modal::None)));
    let book = AddressBook::load(rv_core::StorePaths::in_dir(dir.path().into())).unwrap();
    assert!(book.get(id).unwrap().remember_password);
    assert_eq!(book.get(id).unwrap().username.as_deref(), Some("mac-user"));
}

#[gpui::test]
fn offscreen_successful_password_retry_updates_saved_connection(cx: &mut TestAppContext) {
    let connection = Connection::new("Office", "example.test", 5900);
    let id = connection.id;
    let (app, cx, dir) = setup(cx, vec![connection.clone()]);
    let mut request = ConnectRequest::from_connection(&connection, Some("new password".into()));
    app.update(cx, |app, cx| {
        assert_eq!(
            app.save_retried_password(&request, true, cx).unwrap(),
            Some(id)
        );
    });
    let paths = rv_core::StorePaths::in_dir(dir.path().into());
    assert_eq!(
        paths.load_password(id).unwrap().as_deref(),
        Some("new password")
    );
    assert!(
        AddressBook::load(paths.clone())
            .unwrap()
            .get(id)
            .unwrap()
            .remember_password
    );

    request.password = Some("one-time password".into());
    app.update(cx, |app, cx| {
        assert_eq!(
            app.save_retried_password(&request, false, cx).unwrap(),
            Some(id)
        );
    });
    assert_eq!(paths.load_password(id).unwrap(), None);
    assert!(
        !AddressBook::load(paths)
            .unwrap()
            .get(id)
            .unwrap()
            .remember_password
    );
}

#[gpui::test]
fn offscreen_search_and_view_shortcuts_keep_address_book_intact(cx: &mut TestAppContext) {
    let office = Connection::new("Office", "office.test", 5900);
    let lab = Connection::new("Lab", "lab.test", 5900);
    let (app, cx, _dir) = setup(cx, vec![office, lab]);
    cx.simulate_keystrokes("ctrl-l ctrl-b ctrl-f");
    cx.simulate_input("lab");
    app.read_with(cx, |app, cx| {
        assert!(matches!(app.view_mode, ViewMode::List));
        assert!(app.collapsed);
        assert_eq!(app.query(cx), "lab");
        assert_eq!(app.book.connections().len(), 2);
    });
    cx.simulate_keystrokes("escape");
    app.read_with(cx, |app, cx| assert!(app.query(cx).is_empty()));
}

#[gpui::test]
fn offscreen_username_can_be_cleared_and_does_not_leak_into_new_connection(
    cx: &mut TestAppContext,
) {
    let mut connection = Connection::new("Office", "example.test", 5900);
    connection.username = Some("mac-user".into());
    let id = connection.id;
    let (app, cx, dir) = setup(cx, vec![connection]);
    app.update(cx, |app, _| app.selected = Some(id));
    cx.dispatch_action(OpenProperties);
    click(cx, "modal-cancel");
    cx.update(|window, cx| app.read(cx).focus.clone().focus(window, cx));
    cx.dispatch_action(NewConnection);
    app.read_with(cx, |app, cx| {
        assert!(app.username_input.read(cx).value().is_empty())
    });
    click(cx, "modal-cancel");
    cx.update(|window, cx| app.read(cx).focus.clone().focus(window, cx));
    cx.dispatch_action(OpenProperties);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.username_input
                .update(cx, |input, cx| input.set_value("  ", window, cx));
        })
    });
    click(cx, "modal-save");
    let book = AddressBook::load(rv_core::StorePaths::in_dir(dir.path().into())).unwrap();
    assert!(book.get(id).unwrap().username.is_none());
    assert!(
        ConnectRequest::from_connection(book.get(id).unwrap(), None)
            .username
            .is_none()
    );
}

#[gpui::test]
fn backup_cards_deduplicate_and_edit_persisted_notes(cx: &mut TestAppContext) {
    let device = Connection::new("phone", "example.test", 5900);
    let device_id = device.id;
    let (app, cx, dir) = setup(cx, vec![device]);
    let id = "C9EB7804-2062-4519-AC8D-6F68972574F3";
    let reply = serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","backups":[{"kind":"snapshot","backup_id":"snapshot:1","idfv":id,"display_name":"店铺","note":"来自手机"}]});
    app.update(cx, |app, cx| {
        app.sync_phone_backups(
            device_id,
            "lt.manodrabuziai.fr",
            &reply,
            cx.entity().entity_id(),
            |_, _| {},
            cx,
        )
    });
    cx.run_until_parked();
    app.update(cx, |app, cx| {
        app.sync_phone_backups(
            device_id,
            "lt.manodrabuziai.fr",
            &reply,
            cx.entity().entity_id(),
            |_, _| {},
            cx,
        )
    });
    cx.run_until_parked();
    app.read_with(cx, |app, _| assert_eq!(app.home.apps.len(), 1));
    let key = rv_core::workspace::AppId::from_idfv(id).unwrap();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_app_card(key.clone(), window, cx);
            app.home
                .note
                .update(cx, |s, cx| s.set_value("本地备注", window, cx));
        })
    });
    app.update(cx, |app, cx| app.save_app_card(cx));
    cx.run_until_parked();
    let store =
        rv_core::workspace::WorkspaceStore::open(&rv_core::StorePaths::in_dir(dir.path().into()))
            .unwrap();
    assert_eq!(store.load(&key).unwrap().note, "本地备注");
}

#[gpui::test]
fn home_filters_preserve_phone_selection_and_all_tag_choices(cx: &mut TestAppContext) {
    let device = Connection::new("phone", "example.test", 5900);
    let device_id = device.id;
    let (app, cx, dir) = setup(cx, vec![device]);
    let id = rv_core::workspace::AppId::from_idfv("C9EB7804-2062-4519-AC8D-6F68972574F3").unwrap();
    let reply = serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","backups":[{"kind":"snapshot","backup_id":"snapshot:1","idfv":id.as_str(),"display_name":"店铺"}]});
    let mut store =
        rv_core::workspace::WorkspaceStore::open(&rv_core::StorePaths::in_dir(dir.path().into()))
            .unwrap();
    store
        .sync_backups(device_id, "lt.manodrabuziai.fr", &reply)
        .unwrap();
    let mut card = store.load(&id).unwrap();
    card.tags = vec!["法国".into(), "工作".into()];
    store.save(&card).unwrap();
    app.update(cx, |app, cx| {
        app.selected = Some(device_id);
        app.reload_home(cx);
    });
    cx.run_until_parked();
    click(cx, "app-filter-1");
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert_eq!(app.selected, Some(device_id));
        assert!(app.home.apps.is_empty());
        assert_eq!(app.home.available_tags, vec!["工作", "法国"]);
    });
}

#[gpui::test]
fn offscreen_connection_ellipsis_edits_its_target_in_grid_and_list(cx: &mut TestAppContext) {
    let first = Connection::new("First", "first.test", 5900);
    let second = Connection::new("Second", "second.test", 5900);
    let first_id = first.id;
    let second_id = second.id;
    let (app, cx, _dir) = setup(cx, vec![first, second]);
    cx.simulate_resize(size(px(1100.), px(720.)));
    for mode in [ViewMode::Grid, ViewMode::List] {
        app.update(cx, |app, cx| {
            app.view_mode = mode;
            app.selected = Some(first_id);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let prefix = "device-row";
        let target = cx
            .debug_bounds(Box::leak(format!("{prefix}-{second_id}").into_boxed_str()))
            .unwrap();
        cx.simulate_mouse_move(target.center(), None, Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        click(cx, &format!("connection-menu-{second_id}"));
        // First Down selects Connect, second Down selects Edit.
        cx.simulate_keystrokes("down down enter");
        cx.run_until_parked();
        app.read_with(cx, |app, _| {
            assert_eq!(
                app.editing,
                Some(second_id),
                "editing wrong mode {} first {first_id}",
                mode == ViewMode::Grid
            );
            assert_eq!(
                app.selected,
                Some(second_id),
                "selection wrong mode {} first {first_id}",
                mode == ViewMode::Grid
            );
            assert!(matches!(app.modal, Modal::Connection));
            assert!(!app.credential_busy);
            assert_eq!(app.book.connections().len(), 2);
        });
        app.update(cx, |app, cx| app.close_modal(cx));
    }
}

#[gpui::test]
fn offscreen_validation_feedback_survives_footer_removal(cx: &mut TestAppContext) {
    let (_app, cx, _dir) = setup(cx, vec![]);
    click(cx, "management-new");
    click(cx, "modal-connect");
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let feedback = cx
        .debug_bounds("management-feedback")
        .expect("invalid address must stay visible in its editor");
    let modal = cx.debug_bounds("modal-card").unwrap();
    assert!(feedback.origin.y >= modal.origin.y && feedback.bottom() <= modal.bottom());
}

#[gpui::test]
fn offscreen_invalid_zxtouch_port_keeps_editor_open(cx: &mut TestAppContext) {
    let (app, cx, dir) = setup(cx, vec![]);
    cx.simulate_keystrokes("ctrl-n");
    for port in ["0", "65536", "6000x", "-1"] {
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.server_input.update(cx, |input, cx| {
                    input.set_value("example.test:5901", window, cx)
                });
                app.zxtouch_port_input
                    .update(cx, |input, cx| input.set_value(port, window, cx));
                app.submit_connect(false, window, cx);
                assert!(matches!(app.modal, Modal::Connection));
            });
        });
    }
    assert!(
        AddressBook::load(rv_core::StorePaths::in_dir(dir.path().into()))
            .unwrap()
            .connections()
            .is_empty()
    );
}

#[gpui::test]
fn offscreen_editor_derives_zxtouch_default_and_omits_connection_progress(cx: &mut TestAppContext) {
    let mut phone = rv_core::Connection::new("iPhonX", "172.16.19.47", 5901);
    phone.zxtouch_port = None;
    let (app, cx, dir) = setup(cx, vec![phone.clone()]);
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.status = "Connecting to iPhonX…".into();
            app.open_editor(Some(&phone), window, cx);
            assert_eq!(app.zxtouch_port_input.read(cx).value().as_ref(), "6000");
            assert!(app.connection_error.is_none());
        });
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("management-feedback").is_none());
    let vnc = cx.debug_bounds("vnc-address-input").unwrap();
    let zx = cx.debug_bounds("zxtouch-port-input").unwrap();
    assert!(zx.top() > vnc.bottom() && zx.top() - vnc.bottom() <= px(20.));
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.zxtouch_port_input
                .update(cx, |input, cx| input.set_value("", window, cx));
        })
    });
    click(cx, "modal-save");
    let book = AddressBook::load(rv_core::StorePaths::in_dir(dir.path().into())).unwrap();
    assert_eq!(book.get(phone.id).unwrap().zxtouch_port, Some(6000));
}

#[gpui::test]
fn home_phone_control_reads_metadata_and_opens_environment_without_vnc(cx: &mut TestAppContext) {
    use crate::session_window::{SessionOptions, SessionView};
    use rv_session::{AppEvent, SessionEvent, SessionHandle};
    let device = Connection::new("phone", "example.test", 5901);
    let id = device.id;
    let (app, cx, _dir) = setup(cx, vec![device.clone()]);
    let (handle, peer) = SessionHandle::test_pair();
    let view = cx.update(|window, cx| {
        let options = SessionOptions {
            scale: rv_core::ScaleMode::Fit,
            pin_toolbar: false,
            menu_key: "F8".into(),
            hide_shots: true,
            thumb_path: None,
            app_icon_cache: None,
            address_book: Some(app.downgrade()),
            transfer_folders: Default::default(),
            app_shortcuts: vec![],
            remember_password: false,
        };
        let view = cx.new(|cx| {
            SessionView::with_control_test_handle(
                ConnectRequest::from_connection(&device, None),
                options,
                handle,
                window,
                cx,
            )
        });
        app.update(cx, |app, _| {
            app.home.control_loading.remove(&id);
            app.home.controls.insert(
                id,
                super::home::control::PhoneControl::new(view.clone(), &device),
            );
        });
        peer.events.send(SessionEvent::ControlState(true)).unwrap();
        peer.events
            .send(SessionEvent::Apps(AppEvent::DeviceInfo(
                serde_json::json!({"model":"iPhone Test","os_version":"15.8.8"}),
            )))
            .unwrap();
        view.update(cx, |view, cx| view.pump_control_test(cx));
        app.update(cx, |app, cx| {
            assert!(app.phone_online(id, cx));
            assert!(app.home.sessions.is_empty());
            assert_eq!(
                app.book.get(id).unwrap().model.as_deref(),
                Some("iPhone Test")
            );
            app.show_phone_backups(id, None, window, cx);
            assert!(matches!(app.modal, Modal::PhoneControl(target) if target == id));
            assert!(
                app.home.sessions.is_empty(),
                "home actions must not create a VNC window"
            );
        });
        view
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("function-tab-App 环境").is_some());
    click(cx, "function-close");
    app.read_with(cx, |app, cx| {
        assert!(matches!(app.modal, Modal::None));
        assert!(
            app.phone_online(id, cx),
            "closing the panel must retain phone control"
        );
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("function-close").is_none());
    assert!(
        cx.debug_bounds(Box::leak(
            format!("device-status-online-{id}").into_boxed_str()
        ))
        .is_some()
    );
    assert!(
        cx.debug_bounds(Box::leak(
            format!("device-status-offline-{id}").into_boxed_str()
        ))
        .is_none()
    );
    cx.update(|_, cx| {
        peer.events.send(SessionEvent::ControlState(false)).unwrap();
        view.update(cx, |view, cx| view.pump_control_test(cx));
        app.read_with(cx, |app, cx| assert!(!app.phone_online(id, cx)));
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        cx.debug_bounds(Box::leak(
            format!("device-status-offline-{id}").into_boxed_str()
        ))
        .is_some()
    );
    assert!(
        cx.debug_bounds(Box::leak(
            format!("device-status-online-{id}").into_boxed_str()
        ))
        .is_none()
    );
}

#[gpui::test]
fn saved_password_editor_shows_mask_without_submitting_mask_as_password(cx: &mut TestAppContext) {
    let mut phone = Connection::new("phone", "example.test", 5901);
    phone.remember_password = true;
    let id = phone.id;
    let (app, cx, _dir) = setup(cx, vec![phone.clone()]);
    app.read_with(cx, |app, _| {
        app.book
            .paths()
            .save_password(id, "fixture-secret")
            .unwrap()
    });
    cx.update(|window, cx| app.update(cx, |app, cx| app.open_editor(Some(&phone), window, cx)));
    cx.run_until_parked();
    app.read_with(cx, |app, cx| {
        let input = app.password_input.read(cx);
        assert_eq!(input.presentation().placeholder().as_ref(), "********");
        assert!(input.unmask_value().is_empty());
    });
    cx.update(|window, cx| app.update(cx, |app, cx| app.submit_connect(false, window, cx)));
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert_eq!(
            app.book.paths().load_password(id).unwrap().as_deref(),
            Some("fixture-secret")
        )
    });
    cx.update(|window, cx| app.update(cx, |app, cx| app.open_editor(None, window, cx)));
    cx.run_until_parked();
    app.read_with(cx, |app, cx| {
        assert_eq!(
            app.password_input
                .read(cx)
                .presentation()
                .placeholder()
                .as_ref(),
            "密码（可选）"
        )
    });
}

#[gpui::test]
fn card_delete_defaults_to_phone_and_can_be_local_only(cx: &mut TestAppContext) {
    use rv_core::workspace::{AppId, WorkspaceStore};
    let device = Connection::new("phone", "example.test", 5901);
    let (app, cx, _dir) = setup(cx, vec![device.clone()]);
    let id = AppId::from_idfv("C9EB7804-2062-4519-AC8D-6F68972574F3").unwrap();
    let other = AppId::from_idfv("7A70B21A-2F9D-4F66-81C4-6D21355758D7").unwrap();
    let response = serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","backups":[
        {"backup_id":"snapshot:20261007-01","kind":"snapshot","display_name":"shop","idfv":id.as_str()},
        {"backup_id":"snapshot:20261007-02","kind":"snapshot","display_name":"other","idfv":other.as_str()}
    ]});
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            WorkspaceStore::open(app.book.paths())
                .unwrap()
                .sync_backups(device.id, "lt.manodrabuziai.fr", &response)
                .unwrap();
            app.open_app_delete(id.clone(), cx);
            assert!(app.home.deletion.as_ref().unwrap().phone);
            app.confirm_app_delete(cx);
            assert!(app.home.deletion.as_ref().unwrap().error.is_some());
            assert!(
                WorkspaceStore::open(app.book.paths())
                    .unwrap()
                    .load(&id)
                    .is_ok()
            );
        })
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("delete-phone-backup").is_some());
    click(cx, "delete-phone-backup");
    app.read_with(cx, |app, _| {
        assert!(!app.home.deletion.as_ref().unwrap().phone)
    });
    click(cx, "confirm-app-delete");
    app.read_with(cx, |app, _| {
        assert!(matches!(app.modal, Modal::None));
        let store = WorkspaceStore::open(app.book.paths()).unwrap();
        assert!(store.load(&id).is_err());
        assert!(store.load(&other).is_ok());
        assert!(
            store
                .phone_state(device.id, "lt.manodrabuziai.fr")
                .unwrap()
                .is_some()
        );
    });
}

#[gpui::test]
fn shop_tags_edit_and_local_deletion_do_not_call_phone(cx: &mut TestAppContext) {
    use crate::session_window::{SessionOptions, SessionView};
    use rv_core::workspace::{AppId, WorkspaceStore};
    use rv_session::{SessionEvent, SessionHandle};
    let device = Connection::new("phone", "example.test", 5901);
    let (app, cx, _dir) = setup(cx, vec![device.clone()]);
    let id = AppId::from_idfv("C9EB7804-2062-4519-AC8D-6F68972574F3").unwrap();
    let (handle, mut peer) = SessionHandle::test_pair();
    let _view = cx.update(|window, cx| {
        let view = cx.new(|cx| SessionView::with_control_test_handle(
            ConnectRequest::from_connection(&device, None),
            SessionOptions { scale: rv_core::ScaleMode::Fit, pin_toolbar: false,
                menu_key: "F8".into(), hide_shots: true, thumb_path: None,
                app_icon_cache: None,
                address_book: Some(app.downgrade()), transfer_folders: Default::default(),
                app_shortcuts: vec![], remember_password: false }, handle, window, cx));
        app.update(cx, |app, cx| {
            app.home.control_loading.remove(&device.id);
            app.home.controls.insert(device.id, super::home::control::PhoneControl::new(view.clone(), &device));
            let mut store = WorkspaceStore::open(app.book.paths()).unwrap();
            store.sync_backups(device.id, "lt.manodrabuziai.fr", &serde_json::json!({"bundle_id":"lt.manodrabuziai.fr", "backups":[
                {"backup_id":"snapshot:fixture", "kind":"snapshot", "display_name":"shop", "idfv":id.as_str()}
            ]})).unwrap();
            let mut card = store.load(&id).unwrap();
            card.tags = vec!["France".into(), "Fashion".into()];
            store.save(&card).unwrap();
            app.reload_home(cx);
        });
        peer.events.send(SessionEvent::ControlState(true)).unwrap();
        view.update(cx, |view, cx| view.pump_control_test(cx));
        view
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("shop-product-skeleton").is_none());
    assert!(
        cx.debug_bounds(Box::leak(
            format!("app-card-tags-{}", id.as_str()).into_boxed_str()
        ))
        .is_some()
    );
    cx.update(|window, cx| app.update(cx, |app, cx| app.open_app_detail(id.clone(), window, cx)));
    app.read_with(cx, |app, _| assert!(matches!(app.modal, Modal::Shop)));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("shop-detail-skeleton").is_none());
    app.update(cx, |app, cx| app.close_modal(cx));
    cx.update(|window, cx| app.update(cx, |app, cx| app.open_app_card(id.clone(), window, cx)));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("app-edit-form").is_some());
    assert!(
        cx.debug_bounds("shop-detail-skeleton").is_none(),
        "editing must not render business data"
    );
    assert!(cx.debug_bounds("shop-operations").is_none());
    app.update(cx, |app, cx| app.close_modal(cx));
    app.update(cx, |app, cx| {
        app.open_app_delete(id.clone(), cx);
        app.home.deletion.as_mut().unwrap().phone = false;
        app.confirm_app_delete(cx);
    });
    app.read_with(cx, |app, _| {
        assert!(app.home.deletion.is_none());
        assert!(
            WorkspaceStore::open(app.book.paths())
                .unwrap()
                .load(&id)
                .is_err()
        );
        assert!(matches!(app.modal, Modal::None));
    });
    assert!(std::iter::from_fn(|| peer.commands.try_recv().ok()).all(|command| match command {
        rv_session::SessionCommand::Function(rv_session::FunctionCommand::Scoped {command,..}) =>
            !matches!(*command, rv_session::FunctionCommand::Invoke {id,..} if id=="app-delete"),
        rv_session::SessionCommand::Function(rv_session::FunctionCommand::Invoke {id,..}) => id!="app-delete",
        _ => true,
    }));
}

#[gpui::test]
fn proxy_manager_edits_credentials_and_card_editor_keeps_fixed_binding(cx: &mut TestAppContext) {
    use rv_core::workspace::{AppId, ProxyMode, SocksProxy, WorkspaceStore};
    let device = Connection::new("phone", "example.test", 5900);
    let device_id = device.id;
    let (app, cx, dir) = setup(cx, vec![device]);
    let paths = rv_core::StorePaths::in_dir(dir.path().into());
    let id = AppId::from_idfv("C9EB7804-2062-4519-AC8D-6F68972574F3").unwrap();
    let proxy = SocksProxy {
        protocol: Default::default(),
        front_proxy_id: None,
        id: uuid::Uuid::new_v4().to_string(),
        name: "Shop exit".into(),
        host: "127.0.0.1".into(),
        port: 1080,
        username: "user".into(),
        password: "actual-secret".into(),
        mode: ProxyMode::Exclusive,
        ip: Default::default(),
    };
    let mut store = WorkspaceStore::open(&paths).unwrap();
    store.sync_backups(device_id,"lt.manodrabuziai.fr",&serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","backups":[{"kind":"snapshot","backup_id":"snapshot:1","idfv":id.as_str(),"display_name":"shop"}]})).unwrap();
    store.save_proxy(&proxy).unwrap();
    store.bind_proxy(&id, Some(&proxy.id)).unwrap();
    cx.update(|window, cx| app.update(cx, |app, cx| app.open_proxy_manager(window, cx)));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("settings-proxies").is_some());
    click(cx, "proxy-save");
    let saved = store.proxies().unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].password, "actual-secret");
    assert_eq!(saved[0].mode, ProxyMode::Exclusive);
    click(cx, "settings-back");
    app.read_with(cx, |app, _| assert!(matches!(app.modal, Modal::None)));
    cx.update(|window, cx| app.update(cx, |app, cx| app.open_app_card(id.clone(), window, cx)));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("app-proxy-binding").is_some());
    app.update(cx, |app, cx| app.save_app_card(cx));
    assert_eq!(store.proxy_binding(&id).unwrap(), Some(proxy.id.clone()));
    cx.update(|window, cx| app.update(cx, |app, cx| app.open_app_card(id.clone(), window, cx)));
    app.read_with(cx, |app, cx| {
        assert_eq!(
            app.home.proxies.binding_select.read(cx).selected_value(),
            Some(&proxy.id)
        );
    });
    app.update(cx, |app, cx| {
        app.home.proxies.binding_select.update(cx, |_, cx| {
            cx.emit(gpui_component::select::SelectEvent::<
                Vec<super::home::ProxyChoice>,
            >::Confirm(Some(String::new())));
        });
    });
    cx.run_until_parked();
    app.update(cx, |app, cx| app.save_app_card(cx));
    assert_eq!(store.proxy_binding(&id).unwrap(), None);
}

#[gpui::test]
fn full_window_settings_keeps_home_state_and_cross_page_focus(cx: &mut TestAppContext) {
    use super::settings::SettingsPage;
    use gpui::Focusable;
    let phone = Connection::new("phone", "example.test", 5900);
    let id = phone.id;
    let (app, cx, _dir) = setup(cx, vec![phone]);
    app.update(cx, |app, _| {
        app.selected = Some(id);
        app.collapsed = true;
    });
    cx.update(|window, cx| app.update(cx, |app, cx| app.on_prefs(&OpenPreferences, window, cx)));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("settings-page").is_some());
    assert!(cx.debug_bounds("home-content").is_none());
    assert!(cx.debug_bounds("management-toolbar").is_none());
    cx.simulate_keystrokes("ctrl-n");
    app.read_with(cx, |app, _| assert!(matches!(app.modal, Modal::None)));
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.settings.theme.focus_handle(cx).focus(window, cx);
            app.select_settings_page(SettingsPage::Proxies, window, cx);
            assert!(app.focus.is_focused(window));
            app.home
                .proxies
                .front_select
                .focus_handle(cx)
                .focus(window, cx);
            app.select_settings_page(SettingsPage::General, window, cx);
            assert!(app.focus.is_focused(window));
            app.on_focus_search(&FocusSearch, window, cx);
            assert!(!app.search.focus_handle(cx).is_focused(window));
        })
    });
    click(cx, "settings-back");
    app.read_with(cx, |app, _| {
        assert!(app.settings.page.is_none());
        assert_eq!(app.selected, Some(id));
        assert!(app.collapsed);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("home-content").is_some());
}

#[gpui::test]
fn settings_component_switches_pages_without_search(cx: &mut TestAppContext) {
    use gpui::Focusable;
    let (app, cx, _dir) = setup(cx, vec![]);
    cx.simulate_resize(size(px(1100.), px(720.)));
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_settings(window, cx);
        })
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("settings-general").is_some());
    assert!(cx.debug_bounds("settings-proxies").is_none());
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.settings.theme.focus_handle(cx).focus(window, cx);
        });
    });
    let root = cx.debug_bounds("settings-page").unwrap();
    let proxy_menu = point(root.left() + px(80.), root.top() + px(74.));
    cx.simulate_mouse_move(proxy_menu, None, Modifiers::default());
    cx.simulate_click(proxy_menu, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("settings-proxies").is_some());
    app.read_with(cx, |app, _| {
        assert_eq!(
            app.settings.page,
            Some(super::settings::SettingsPage::Proxies)
        );
    });
    cx.update(|window, cx| {
        assert!(app.read(cx).focus.is_focused(window));
    });
    cx.update(|window, cx| app.update(cx, |app, cx| app.on_close_modal(&CloseModal, window, cx)));
    app.read_with(cx, |app, _| assert!(app.settings.page.is_none()));
}

#[gpui::test]
fn closing_shop_removes_the_component_dialog_without_an_empty_window(cx: &mut TestAppContext) {
    use gpui_component::WindowExt;
    use rv_core::workspace::{AppId, WorkspaceStore};
    let device = Connection::new("fixture", "127.0.0.1", 9);
    let (app, cx, _dir) = setup(cx, vec![device.clone()]);
    let id = AppId::from_idfv("C9EB7804-2062-4519-AC8D-6F68972574F3").unwrap();
    app.update(cx, |app, cx| {
        WorkspaceStore::open(app.book.paths())
            .unwrap()
            .sync_backups(
                device.id,
                "lt.manodrabuziai.fr",
                &serde_json::json!({"bundle_id":"lt.manodrabuziai.fr", "backups":[{
                    "backup_id":format!("snapshot:{}", id.as_str()), "kind":"snapshot",
                    "display_name":"backup title", "idfv":id.as_str()
                }]}),
            )
            .unwrap();
        app.reload_home(cx);
    });
    cx.run_until_parked();
    for _ in 0..3 {
        cx.update(|window, cx| {
            app.update(cx, |app, cx| app.open_app_detail(id.clone(), window, cx))
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        app.read_with(cx, |app, _| assert!(matches!(app.modal, Modal::Shop)));
        click(cx, "shop-close");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(
                !window.has_active_dialog(cx),
                "closing the shop must leave no empty dialog layer"
            );
        });
        app.read_with(cx, |app, _| assert!(matches!(app.modal, Modal::None)));
        assert!(
            cx.debug_bounds("management-dialog-layer").is_none(),
            "closed dialog must not leave a cached rendered layer"
        );
    }
    // A child dialog shares the shop's stack. Closing the owner must remove both,
    // rather than leaving the owner's builder to render an empty default Dialog.
    cx.update(|window, cx| app.update(cx, |app, cx| app.open_app_detail(id.clone(), window, cx)));
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.open_dialog(cx, |dialog, _, _| dialog.title("child"));
    });
    app.update(cx, |app, cx| app.close_modal(cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            !window.has_active_dialog(cx),
            "closing the shop must also remove its child layers"
        );
    });
    // Match native rendering order: the shell paints overlays before its child
    // AddressBookApp is rendered. A forced second draw used to hide this bug.
    cx.update(|window, cx| app.update(cx, |app, cx| app.open_app_detail(id.clone(), window, cx)));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.update(|window, cx| {
        app.update(cx, |app, cx| app.close_modal(cx));
        let shell = Root::read(window, cx)
            .view()
            .clone()
            .downcast::<WindowRoot>()
            .unwrap();
        shell.update(cx, |_, cx| cx.notify());
        window.draw(cx).clear(cx);
    });
    assert!(
        cx.debug_bounds("management-dialog-layer").is_none(),
        "the first closing frame must not paint a default empty Dialog"
    );
}

#[gpui::test]
fn phone_handoff_cancel_keeps_rv_owner_and_shop_open(cx: &mut TestAppContext) {
    use crate::session_window::{SessionOptions, SessionView};
    use rv_core::workspace::{AppId, ExecutionMode, WorkspaceStore};
    use rv_session::{SessionEvent, SessionHandle};
    let device = Connection::new("fixture", "127.0.0.1", 9);
    let (app, cx, _dir) = setup(cx, vec![device.clone()]);
    let id = AppId::from_idfv("C9EB7804-2062-4519-AC8D-6F68972574F3").unwrap();
    let (handle, peer) = SessionHandle::test_pair();
    let _view = cx.update(|window,cx| {
        let view=cx.new(|cx| SessionView::with_control_test_handle(
            ConnectRequest::from_connection(&device,None),
            SessionOptions { scale:rv_core::ScaleMode::Fit,pin_toolbar:false,menu_key:"F8".into(),hide_shots:true,thumb_path:None,app_icon_cache:None,address_book:Some(app.downgrade()),transfer_folders:Default::default(),app_shortcuts:vec![],remember_password:false },handle,window,cx));
        app.update(cx,|app,cx| {
            app.home.control_loading.remove(&device.id);
            app.home.controls.insert(device.id,super::home::control::PhoneControl::new(view.clone(),&device));
            WorkspaceStore::open(app.book.paths()).unwrap().sync_backups(device.id,"lt.manodrabuziai.fr",&serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","backups":[{"backup_id":format!("snapshot:{}",id.as_str()),"kind":"snapshot","display_name":"fixture backup","idfv":id.as_str()}]})).unwrap();
            // This fixture represents an adopted RV account, not a new directory entry.
            WorkspaceStore::open(app.book.paths()).unwrap().save_auth(&id,&rv_core::workspace::AppAuth {
                access_token:"fixture-rv-owned".into(),..Default::default()
            }).unwrap();
            app.reload_home(cx);
        });
        peer.events.send(SessionEvent::ControlState(true)).unwrap();
        view.update(cx,|view,cx|view.pump_control_test(cx));
        view
    });
    cx.run_until_parked();
    cx.update(|window, cx| app.update(cx, |app, cx| app.open_app_detail(id.clone(), window, cx)));
    click(cx, "shop-handoff-phone");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    app.read_with(cx, |app, _| {
        assert!(
            matches!(app.modal, Modal::Shop),
            "cancelling handoff must retain the shop"
        );
        let store = WorkspaceStore::open(app.book.paths()).unwrap();
        assert_eq!(store.execution(&id).unwrap().mode, ExecutionMode::Rv);
        assert!(app.home.handoff_running.is_empty());
    });
}

#[gpui::test]
fn rv_takeover_confirmation_is_direct_and_cancel_has_no_effect(cx: &mut TestAppContext) {
    use gpui_component::WindowExt;
    use std::{cell::Cell, rc::Rc};
    let (_app, cx, _dir) = setup(cx, vec![]);
    let confirmations = Rc::new(Cell::new(0));
    let receiver = confirmations.clone();
    cx.update(|window, cx| {
        crate::ui::confirm_execution_handoff(
            crate::ui::ExecutionHandoffPrompt {
                title: "交给 RV",
                description: crate::ui::RV_HANDOFF_DESCRIPTION,
                icon: crate::assets::FunctionIcon::Monitor,
                device: "iPhone7Plus".into(),
                activate_on_phone: false,
                activation_submitted: false,
                backup: "fixture backup".into(),
            },
            window,
            cx,
            move |_, _, _, _| receiver.set(receiver.get() + 1),
        )
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("handoff-acknowledgement").is_none());
    click(cx, "handoff-confirm");
    assert_eq!(
        confirmations.get(),
        1,
        "confirmation must be clickable immediately"
    );
    cx.update(|window, cx| assert!(!window.has_active_dialog(cx)));
    let receiver = confirmations.clone();
    cx.update(|window, cx| {
        crate::ui::confirm_execution_handoff(
            crate::ui::ExecutionHandoffPrompt {
                title: "交给 RV",
                description: crate::ui::RV_HANDOFF_DESCRIPTION,
                icon: crate::assets::FunctionIcon::Monitor,
                device: "iPhone7Plus".into(),
                activate_on_phone: false,
                activation_submitted: false,
                backup: "fixture backup".into(),
            },
            window,
            cx,
            move |_, _, _, _| receiver.set(receiver.get() + 1),
        )
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(confirmations.get(), 1, "cancel cannot dispatch takeover");
    cx.update(|window, cx| assert!(!window.has_active_dialog(cx)));
}

#[gpui::test]
fn shop_rv_takeover_cancel_preserves_phone_source_and_shop(cx: &mut TestAppContext) {
    use crate::session_window::{SessionOptions, SessionView};
    use rv_core::workspace::{AppId, ExecutionMode, WorkspaceStore};
    use rv_session::{SessionEvent, SessionHandle};
    let device = Connection::new("fixture", "127.0.0.1", 9);
    let (app, cx, _dir) = setup(cx, vec![device.clone()]);
    let id = AppId::from_idfv("C9EB7804-2062-4519-AC8D-6F68972574F3").unwrap();
    let (handle, peer) = SessionHandle::test_pair();
    let _view = cx.update(|window,cx| {
        let view=cx.new(|cx| SessionView::with_control_test_handle(
            ConnectRequest::from_connection(&device,None),
            SessionOptions { scale:rv_core::ScaleMode::Fit,pin_toolbar:false,menu_key:"F8".into(),hide_shots:true,thumb_path:None,app_icon_cache:None,address_book:Some(app.downgrade()),transfer_folders:Default::default(),app_shortcuts:vec![],remember_password:false },handle,window,cx));
        app.update(cx,|app,cx| {
            app.home.control_loading.remove(&device.id);
            app.home.controls.insert(device.id,super::home::control::PhoneControl::new(view.clone(),&device));
            WorkspaceStore::open(app.book.paths()).unwrap().sync_backups(device.id,"lt.manodrabuziai.fr",&serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","backups":[{"backup_id":format!("snapshot:{}",id.as_str()),"kind":"snapshot","display_name":"fixture backup","idfv":id.as_str()}]})).unwrap();
            WorkspaceStore::open(app.book.paths()).unwrap().set_token_source(&id,rv_core::workspace::TokenSource::Phone(Some(device.id))).unwrap();
            app.reload_home(cx);
        });
        peer.events.send(SessionEvent::ControlState(true)).unwrap();
        view.update(cx,|view,cx|view.pump_control_test(cx));
        view
    });
    cx.run_until_parked();
    cx.update(|window, cx| app.update(cx, |app, cx| app.open_app_detail(id.clone(), window, cx)));
    click(cx, "shop-handoff-rv");
    assert!(cx.debug_bounds("handoff-acknowledgement").is_none());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    app.read_with(cx, |app, _| {
        assert!(
            matches!(app.modal, Modal::Shop),
            "cancelling handoff must retain the shop"
        );
        let store = WorkspaceStore::open(app.book.paths()).unwrap();
        assert_eq!(store.execution(&id).unwrap().mode, ExecutionMode::Rv);
        assert_eq!(
            store.token_source(&id).unwrap(),
            rv_core::workspace::TokenSource::Phone(Some(device.id))
        );
        assert!(app.home.handoff_running.is_empty());
    });
}

#[gpui::test]
fn home_search_matches_backup_catalogue_content_and_updates_only_that_shop(
    cx: &mut TestAppContext,
) {
    use rv_core::workspace::WorkspaceStore;
    let device = Connection::new("fixture", "example.invalid", 5900);
    let (app, cx, _dir) = setup(cx, vec![device.clone()]);
    let ids = cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.home.task_worker.take();
            let ids = super::chat::test_support::seed(app.book.paths(), device.id);
            app.reload_home(cx);
            ids
        })
    });
    cx.run_until_parked();
    let paths = app.read_with(cx, |app, _| app.book.paths().clone());
    let catalogue = serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","backups":ids.iter().enumerate().map(|(i,id)|
        serde_json::json!({"kind":"snapshot","idfv":id.as_str(),"backup_id":format!("snapshot:{}",id.as_str()),
            "display_name":format!("saved backup {i}"),"note":if i==1 {"backup-only-search-text"} else {""}})).collect::<Vec<_>>()});
    WorkspaceStore::open(&paths)
        .unwrap()
        .sync_backups(device.id, "lt.manodrabuziai.fr", &catalogue)
        .unwrap();
    cx.run_until_parked();
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.search.update(cx, |input, cx| {
                input.set_value("backup-only-search-text", window, cx);
                cx.emit(gpui_component::input::InputEvent::Change);
            })
        })
    });
    cx.run_until_parked();
    let sequence = app.read_with(cx, |app, _| {
        assert_eq!(app.home.apps.len(), 1);
        assert_eq!(app.home.apps[0].id, ids[1]);
        app.home.sequence
    });
    let mut updated = catalogue.clone();
    updated["backups"][1]["note"] = serde_json::json!("changed");
    WorkspaceStore::open(&paths)
        .unwrap()
        .sync_backups(device.id, "lt.manodrabuziai.fr", &updated)
        .unwrap();
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert!(app.home.apps.is_empty());
        assert_eq!(
            app.home.sequence, sequence,
            "backup edits update current search by IDFV"
        );
    });
}

#[gpui::test]
fn ownership_icon_filters_update_membership_and_result_count(cx: &mut TestAppContext) {
    use rv_core::workspace::{ExecutionMode, TokenSource, WorkspaceStore};
    let device = Connection::new("fixture", "example.invalid", 5900);
    let (app, cx, _dir) = setup(cx, vec![device.clone()]);
    let ids = cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.home.task_worker.take();
            let ids = super::chat::test_support::seed(app.book.paths(), device.id);
            WorkspaceStore::open(app.book.paths())
                .unwrap()
                .set_token_source(&ids[1], TokenSource::Phone(Some(device.id)))
                .unwrap();
            app.reload_home(cx);
            ids
        })
    });
    cx.run_until_parked();
    click(cx, "app-filter-4");
    app.read_with(cx, |app, _| {
        assert_eq!(app.home.apps.len(), 2);
        assert!(!app.home.apps.iter().any(|app| app.id == ids[1]));
    });
    click(cx, "app-filter-5");
    let sequence = app.read_with(cx, |app, _| {
        assert_eq!(app.home.apps.len(), 1);
        assert_eq!(app.home.apps[0].id, ids[1]);
        assert_eq!(app.execution_mode(&ids[1]), ExecutionMode::Phone);
        app.home.sequence
    });
    assert!(cx.debug_bounds("app-result-count").is_some());
    app.read_with(cx, |app, _| {
        WorkspaceStore::open(app.book.paths())
            .unwrap()
            .set_token_source(&ids[2], TokenSource::Phone(Some(device.id)))
            .unwrap()
    });
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert_eq!(app.home.apps.len(), 2);
        assert_eq!(app.home.sequence, sequence);
    });
    click(cx, "app-filter-0");
    app.read_with(cx, |app, _| assert_eq!(app.home.apps.len(), 3));
    // Directory-only rows remain phone-owned even after their last link disappears.
    let orphan=cx.update(|_,cx|app.update(cx,|app,cx| {
        let id=rv_core::workspace::AppId::from_idfv(&uuid::Uuid::new_v4().to_string()).unwrap();
        let mut store=WorkspaceStore::open(app.book.paths()).unwrap();
        store.sync_backups(device.id,"lt.manodrabuziai.fr",&serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","backups":[
            {"kind":"snapshot","idfv":id.as_str(),"backup_id":format!("snapshot:{}",id.as_str())}]})).unwrap();
        store.sync_backups(device.id,"lt.manodrabuziai.fr",&serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","backups":[]})).unwrap();
        app.reload_home(cx);id
    }));
    cx.run_until_parked();
    click(cx, "app-filter-5");
    app.read_with(cx, |app, _| {
        assert!(app.home.apps.iter().any(|app| app.id == orphan));
        assert_eq!(app.execution_mode(&orphan), ExecutionMode::Phone);
        assert!(
            !app.home
                .takeover_candidates
                .iter()
                .any(|(id, _)| *id == orphan)
        );
    });
}

#[gpui::test]
fn single_shop_events_refresh_only_its_idfv_in_a_141_shop_list(cx: &mut TestAppContext) {
    use rv_core::workspace::{AppFilter, AppId, TokenSource, WorkspaceStore};
    let device = Connection::new("fixture", "example.invalid", 5900);
    let (app, cx, _dir) = setup(cx, vec![device.clone()]);
    let ids=cx.update(|_,cx|app.update(cx,|app,cx| {
        app.home.task_worker.take();
        let mut ids=super::chat::test_support::seed(app.book.paths(),device.id);
        ids.extend((3..141).map(|_|AppId::from_idfv(&uuid::Uuid::new_v4().to_string()).unwrap()));
        let mut store=WorkspaceStore::open(app.book.paths()).unwrap();
        store.sync_backups(device.id,"lt.manodrabuziai.fr",&serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","backups":ids.iter().map(|id|
            serde_json::json!({"kind":"snapshot","idfv":id.as_str(),"backup_id":format!("snapshot:{}",id.as_str()),"display_name":"fixture"})).collect::<Vec<_>>()})).unwrap();
        store.set_token_source(&ids[0],TokenSource::Phone(Some(device.id))).unwrap();
        let mut target=store.load(&ids[0]).unwrap();
        let mut metadata:serde_json::Value=serde_json::from_str(&target.metadata).unwrap();
        metadata["user_id"]=serde_json::json!(1);
        target.metadata=metadata.to_string();
        store.save(&target).unwrap();
        app.reload_home(cx);
        ids
    }));
    cx.run_until_parked();
    let sequence = cx.update(|_, cx| {
        app.update(cx, |app, _| {
            assert_eq!(app.home.apps.len(), 141);
            app.home.row_reads.clear();
            app.home.previews.insert(
                ids[1].clone(),
                rv_business::data::BusinessRow {
                    id: "unrelated-cache".into(),
                    title: "keep cached".into(),
                    summary: String::new(),
                    payload: serde_json::json!({}),
                    fetched_at: 0,
                    visual: Default::default(),
                },
            );
            app.home.sequence
        })
    });
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.change_app(ids[0].clone(), |app| app.favorite = true, cx)
        })
    });
    cx.run_until_parked();
    let paths = app.read_with(cx, |app, _| app.book.paths().clone());
    let mut store = WorkspaceStore::open(&paths).unwrap();
    let plugin = rv_business::strategy("lt.manodrabuziai.fr").unwrap();
    store.business_transaction(|db|plugin.persist(db,&ids[0],rv_business::Operation::Products,&serde_json::json!({"http_status":200,"response":{"code":0,"items":[{"id":77,"user_id":1,"title":"updated product"}]}}))).unwrap();
    store.set_token_source(&ids[0], TokenSource::Rv).unwrap();
    let task = store
        .configured_tasks(&ids[0])
        .unwrap()
        .into_iter()
        .find(|task| task.kind == "refresh")
        .unwrap();
    store.reschedule_task(&task.id, "@every 7d").unwrap();
    let mut tagged = store.load(&ids[0]).unwrap();
    tagged.tags = vec!["only-this-shop".into()];
    store.save(&tagged).unwrap();
    drop(store);
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert_eq!(
            app.home.sequence, sequence,
            "single shop events must not query the full home"
        );
        assert!(!app.home.row_reads.is_empty());
        assert!(app.home.row_reads.iter().flatten().all(|id| *id == ids[0]));
        assert!(
            app.home
                .apps
                .iter()
                .find(|app| app.id == ids[0])
                .unwrap()
                .favorite
        );
        assert_eq!(app.home.previews[&ids[0]].title, "updated product");
        assert_eq!(app.home.previews[&ids[1]].id, "unrelated-cache");
        assert_eq!(app.home.card_context[&ids[0]].token_source, TokenSource::Rv);
        assert!(
            app.home
                .available_tags
                .contains(&"only-this-shop".to_string())
        );
    });
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.home.filter = AppFilter::Favorites;
            app.reload_home(cx);
        })
    });
    cx.run_until_parked();
    let sequence = app.read_with(cx, |app, _| app.home.sequence);
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.change_app(ids[0].clone(), |app| app.favorite = false, cx)
        })
    });
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert!(app.home.apps.is_empty());
        assert_eq!(app.home.sequence, sequence);
    });
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.change_app(ids[0].clone(), |app| app.tags.clear(), cx)
        })
    });
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert!(
            !app.home
                .available_tags
                .contains(&"only-this-shop".to_string())
        );
        assert_eq!(
            app.home.sequence, sequence,
            "off-filter tag edits remain scoped"
        );
    });
}

#[gpui::test]
fn scoped_home_updates_coalesce_and_a_new_filter_wins(cx: &mut TestAppContext) {
    use rv_core::workspace::{AppFilter, WorkspaceStore};
    let device = Connection::new("fixture", "example.invalid", 5900);
    let (app, cx, _dir) = setup(cx, vec![device.clone()]);
    let ids = cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.home.task_worker.take();
            let ids = super::chat::test_support::seed(app.book.paths(), device.id);
            app.reload_home(cx);
            ids
        })
    });
    cx.run_until_parked();
    let sequence = app.read_with(cx, |app, _| app.home.sequence);
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.home.row_reads.clear();
            app.refresh_home_rows([ids[0].clone()], false, cx);
            for _ in 0..10 {
                app.refresh_home_rows([ids[1].clone()], false, cx);
            }
        })
    });
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert_eq!(app.home.sequence, sequence);
        assert_eq!(app.home.row_reads.len(), 2);
        assert_eq!(app.home.row_reads[0], vec![ids[0].clone()]);
        assert_eq!(app.home.row_reads[1], vec![ids[1].clone()]);
    });
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.refresh_home_rows([ids[0].clone()], false, cx);
            app.home.filter = AppFilter::Favorites;
            app.reload_home(cx);
            let mut store = WorkspaceStore::open(app.book.paths()).unwrap();
            let mut target = store.load(&ids[1]).unwrap();
            target.favorite = true;
            store.save(&target).unwrap();
        })
    });
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert_eq!(app.home.apps.len(), 1);
        assert_eq!(app.home.apps[0].id, ids[1]);
        assert!(!app.home.loading && !app.home.row_loading);
        assert!(app.home.pending_rows.is_empty());
    });
}

#[gpui::test]
fn compact_shop_list_keeps_product_refresh_in_preview_and_actions_aligned(cx: &mut TestAppContext) {
    let device = Connection::new("fixture", "example.invalid", 5900);
    let (app, cx, _dir) = setup(cx, vec![device.clone()]);
    let ids = cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.home.task_worker.take();
            let ids = super::chat::test_support::seed(app.book.paths(), device.id);
            app.reload_home(cx);
            ids
        })
    });
    cx.run_until_parked();
    cx.update(|_,cx|app.update(cx,|app,cx| {
        let mut preview=rv_business::data::BusinessRow {
            id:"fixture-product".into(),title:"A long product title that must truncate inside its product column without pushing shop buttons off screen".into(),
            summary:String::new(),payload:serde_json::json!({}),fetched_at:0,visual:Default::default(),
        };
        preview.visual.price="320.0 EUR".into();
        preview.visual.view_count=Some(27);
        preview.visual.favourite_count=Some(3);
        preview.visual.badges=vec!["激活".into(),"可交易".into()];
        app.home.previews.insert(ids[0].clone(),preview);
        app.view_mode=ViewMode::List;
        app.home.card_columns=0;
        cx.notify();
    }));
    let bounds = |cx: &mut VisualTestContext, prefix: &str, id: &rv_core::workspace::AppId| {
        cx.debug_bounds(Box::leak(
            format!("{prefix}-{}", id.as_str()).into_boxed_str(),
        ))
        .unwrap()
    };
    for width in [800., 1100.] {
        cx.simulate_resize(size(px(width), px(720.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let row = bounds(cx, "app-list-row", &ids[0]);
        let empty = bounds(cx, "app-list-row", &ids[1]);
        let product = bounds(cx, "list-product", &ids[0]);
        let refresh = bounds(cx, "card-product-refresh", &ids[0]);
        let actions = bounds(cx, "list-actions", &ids[0]);
        let empty_actions = bounds(cx, "list-actions", &ids[1]);
        assert!(
            row.size.height <= px(72.),
            "compact row was {:?}, empty {:?}, product {:?}, actions {:?}",
            row.size.height,
            empty.size.height,
            product.size,
            actions.size
        );
        assert_eq!(
            row.size.height, empty.size.height,
            "product presence must not add a second section"
        );
        assert!(
            refresh.left() >= product.left() && refresh.right() <= product.right(),
            "refresh stays inside product"
        );
        let title = cx.debug_bounds("product-title-fixture-product").unwrap();
        assert!(
            (refresh.center().y - title.center().y).abs() <= px(1.),
            "refresh must align with the product title"
        );
        assert!(refresh.right() < actions.left());
        assert!(actions.right() <= row.right());
        assert_eq!(actions.right(), empty_actions.right());
        assert!(
            actions.size.width <= px(230.),
            "utility block must stay compact"
        );
        assert!(bounds(cx, "app-backup-info", &ids[0]).right() <= row.right());
    }
    let favorite_size = bounds(cx, "favorite", &ids[0]).size;
    let refresh_size = bounds(cx, "card-product-refresh", &ids[0]).size;
    let info_size = bounds(cx, "app-backup-info", &ids[0]).size;
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.view_mode = ViewMode::Grid;
            cx.notify();
        })
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(bounds(cx, "favorite", &ids[0]).size, favorite_size);
    assert_eq!(
        bounds(cx, "card-product-refresh", &ids[0]).size,
        refresh_size
    );
    assert_eq!(bounds(cx, "app-backup-info", &ids[0]).size, info_size);
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.view_mode = ViewMode::List;
            cx.notify();
        })
    });
    click(cx, &format!("favorite-{}", ids[0].as_str()));
    app.read_with(cx, |app, _| {
        assert!(
            matches!(app.modal, Modal::None),
            "favorite must not open shop"
        )
    });
    click(cx, &format!("app-backup-info-{}", ids[0].as_str()));
    app.read_with(cx, |app, _| {
        assert!(
            matches!(app.modal, Modal::None),
            "backup info must not open shop"
        )
    });
}

#[gpui::test]
fn home_scrollbar_reaches_all_141_cards_in_one_drag(cx: &mut TestAppContext) {
    use rv_core::workspace::{AppId, AppInstance};
    let (app, cx, _dir) = setup(cx, vec![]);
    cx.run_until_parked();
    cx.simulate_resize(size(px(1100.), px(720.)));
    for mode in [ViewMode::Grid, ViewMode::List] {
        let state = cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.home.apps = (0..141)
                    .map(|i| AppInstance {
                        id: AppId::from_idfv(&uuid::Uuid::new_v4().to_string()).unwrap(),
                        bundle_id: "example.scroll-test".into(),
                        title: format!("Card {i}"),
                        identity_key: None,
                        tags: vec![],
                        note: if i % 3 == 0 {
                            "Variable card height".into()
                        } else {
                            String::new()
                        },
                        metadata: "{}".into(),
                        favorite: false,
                        pinned: false,
                        archived: false,
                        position: i,
                        group_name: String::new(),
                        created_at: 0,
                        updated_at: 0,
                        last_used_at: None,
                        revision: 0,
                    })
                    .collect();
                app.home.previews = app
                    .home
                    .apps
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| i % 3 == 0)
                    .map(|(i, app)| {
                        (
                            app.id.clone(),
                            rv_business::data::BusinessRow {
                                id: i.to_string(),
                                title: "Product preview".into(),
                                summary: "Variable card height\nSecond line".into(),
                                payload: serde_json::json!({}),
                                fetched_at: 0,
                                visual: Default::default(),
                            },
                        )
                    })
                    .collect();
                app.home.card_columns = 0;
                app.view_mode = mode;
                cx.notify();
                app.home.card_list.clone()
            })
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let rows = state.item_count();
        assert!(rows > 10);
        state.scrollbar_drag_started();
        let extent = state.max_offset_for_scrollbar().y;
        state.set_offset_from_scrollbar(point(px(0.), -extent));
        state.scrollbar_drag_ended();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            state.is_scrolled_to_end().unwrap_or(false),
            "one drag must reach the actual end"
        );
        assert!(
            state.bounds_for_item(rows - 1).is_some(),
            "last card row must be rendered"
        );
        // Once measured, redraw and scrollbar movement must remain virtualized.
        cx.update(|_, cx| {
            app.update(cx, |app, cx| {
                app.home.card_render_count.set(0);
                cx.notify();
            })
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let drawn = app.read_with(cx, |app, _| app.home.card_render_count.get());
        assert!(drawn > 0 && drawn < 141, "redraw laid out {drawn} cards");
        state.scrollbar_drag_started();
        state.set_offset_from_scrollbar(point(px(0.), px(0.)));
        state.scrollbar_drag_ended();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(state.logical_scroll_top().item_ix, 0);
        assert!(state.bounds_for_item(0).is_some());
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: state.bounds_for_item(0).unwrap().center(),
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-180.))),
            ..Default::default()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let top = state.logical_scroll_top();
        assert!(
            top.item_ix > 0 || top.offset_in_item > px(0.),
            "wheel must move the list"
        );
        for width in [800., 1100.] {
            cx.simulate_resize(size(px(width), px(720.)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            state.scrollbar_drag_started();
            let extent = state.max_offset_for_scrollbar().y;
            state.set_offset_from_scrollbar(point(px(0.), -extent));
            state.scrollbar_drag_ended();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(
                state.is_scrolled_to_end().unwrap_or(false),
                "resize must retain a complete scroll range"
            );
            assert!(state.bounds_for_item(state.item_count() - 1).is_some());
        }
    }
}

#[gpui::test]
fn phone_directory_sync_141_idfvs_never_reads_state_or_creates_tasks(cx: &mut TestAppContext) {
    use crate::session_window::{SessionOptions, SessionView};
    use rv_core::workspace::{AppAuth, AppId, WorkspaceStore};
    let device = Connection::new("phone", "example.invalid", 5900);
    let (app, cx, _dir) = setup(cx, vec![device.clone()]);
    let (handle, mut peer) = rv_session::SessionHandle::test_pair();
    let view = cx.update(|window, cx| {
        cx.new(|cx| {
            SessionView::with_control_test_handle(
                ConnectRequest::from_connection(&device, None),
                SessionOptions {
                    scale: rv_core::ScaleMode::Fit,
                    pin_toolbar: false,
                    menu_key: "F8".into(),
                    hide_shots: true,
                    thumb_path: None,
                    app_icon_cache: None,
                    address_book: Some(app.downgrade()),
                    transfer_folders: Default::default(),
                    app_shortcuts: vec![],
                    remember_password: false,
                },
                handle,
                window,
                cx,
            )
        })
    });
    cx.update(|_, cx| {
        app.update(cx, |app, _| {
            app.home.task_worker.take();
        })
    });
    let ids: Vec<_> = (0..141)
        .map(|_| AppId::from_idfv(&uuid::Uuid::new_v4().to_string()).unwrap())
        .collect();
    let directory = serde_json::json!({"bundle_id":"lt.manodrabuziai.fr","backups":ids.iter().map(|id|
        serde_json::json!({"kind":"snapshot","idfv":id.as_str(),"backup_id":format!("snapshot:{}",id.as_str()),"display_name":"fixture"})).collect::<Vec<_>>()});
    while peer.commands.try_recv().is_ok() {}
    for _ in 0..2 {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.preview_backup_directory_reply("lt.manodrabuziai.fr", directory.clone(), cx)
            })
        });
        cx.run_until_parked();
        assert!(
            peer.commands.try_recv().is_err(),
            "directory completion must not enqueue profile/token requests"
        );
        app.read_with(cx, |app, _| {
            assert!(
                matches!(app.modal, Modal::None),
                "must not open an initial proxy dialog"
            );
            let store = WorkspaceStore::open(app.book.paths()).unwrap();
            assert_eq!(store.list(&Default::default()).unwrap().len(), 141);
            for id in &ids {
                assert!(store.auth(id).unwrap().is_none());
                assert!(store.app_state_info(id).unwrap().is_none());
                assert!(store.configured_tasks(id).unwrap().is_empty());
            }
        });
    }
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.open_app_detail(ids[0].clone(), window, cx)
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        cx.debug_bounds("shop-handoff-rv").is_some(),
        "a directory-only shop must offer explicit RV takeover"
    );
    cx.update(|_, cx| app.update(cx, |app, cx| app.close_modal(cx)));
    let paths = app.read_with(cx, |app, _| app.book.paths().clone());
    WorkspaceStore::open(&paths)
        .unwrap()
        .save_auth(
            &ids[0],
            &AppAuth {
                access_token: "preserved-rv-token".into(),
                ..Default::default()
            },
        )
        .unwrap();
    cx.run_until_parked();
    while peer.commands.try_recv().is_ok() {}
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.preview_backup_directory_reply("lt.manodrabuziai.fr", directory, cx)
        })
    });
    cx.run_until_parked();
    assert!(peer.commands.try_recv().is_err());
    assert_eq!(
        WorkspaceStore::open(&paths)
            .unwrap()
            .auth(&ids[0])
            .unwrap()
            .unwrap()
            .access_token,
        "preserved-rv-token"
    );
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.rv_takeover_finished(&ids[0], view.entity_id(), None, cx)
        })
    });
    cx.run_until_parked();
    let tasks = WorkspaceStore::open(&paths)
        .unwrap()
        .configured_tasks(&ids[0])
        .unwrap();
    assert_eq!(tasks.len(), 7);
    assert!(
        tasks
            .iter()
            .all(|task| !task.enabled && task.next_run_at.is_none())
    );
}

#[gpui::test]
fn profile_progress_callback_does_not_read_the_borrowed_address_book(cx: &mut TestAppContext) {
    use crate::session_window::{SessionOptions, SessionView};
    use rv_session::SessionHandle;
    let device = Connection::new("phone", "example.invalid", 5900);
    let (app, cx, _dir) = setup(cx, vec![device.clone()]);
    let (handle, _peer) = SessionHandle::test_pair();
    let profile_id = rv_core::workspace::AppId::from_idfv("C9EB7804-2062-4519-AC8D-6F68972574F3").unwrap();
    let view = cx.update(|window, cx| {
        cx.new(|cx| {
            SessionView::with_control_test_handle(
                ConnectRequest::from_connection(&device, None),
                SessionOptions {
                    scale: rv_core::ScaleMode::Fit,
                    pin_toolbar: false,
                    menu_key: "F8".into(),
                    hide_shots: true,
                    thumb_path: None,
                    app_icon_cache: None,
                    address_book: Some(app.downgrade()),
                    transfer_folders: Default::default(),
                    app_shortcuts: vec![],
                    remember_password: false,
                },
                handle,
                window,
                cx,
            )
        })
    });
    cx.update(|_, cx| {
        app.update(cx, |_app, cx| {
            view.update(cx, |view, cx| {
                view.backup_profile_result(&profile_id, true, None, Some("正在同步账号备份：1/2".into()), cx)
            });
        })
    });
}

#[gpui::test]
fn profile_completion_waits_until_both_book_and_phone_updates_end(cx: &mut TestAppContext) {
    use crate::session_window::{SessionOptions, SessionView};
    use rv_session::SessionHandle;
    let device = Connection::new("phone", "example.invalid", 5900);
    let (app, cx, _dir) = setup(cx, vec![device.clone()]);
    let (handle, _peer) = SessionHandle::test_pair();
    let view = cx.update(|window, cx| {
        cx.new(|cx| {
            SessionView::with_control_test_handle(
                ConnectRequest::from_connection(&device, None),
                SessionOptions {
                    scale: rv_core::ScaleMode::Fit,
                    pin_toolbar: false,
                    menu_key: "F8".into(),
                    hide_shots: true,
                    thumb_path: None,
                    app_icon_cache: None,
                    address_book: Some(app.downgrade()),
                    transfer_folders: Default::default(),
                    app_shortcuts: vec![],
                    remember_password: false,
                },
                handle,
                window,
                cx,
            )
        })
    });
    let invoked = std::rc::Rc::new(std::cell::Cell::new(false));
    for saved in [true, false] {
        let profile_id = rv_core::workspace::AppId::from_idfv("C9EB7804-2062-4519-AC8D-6F68972574F3").unwrap();
        invoked.set(false);
        let completed = invoked.clone();
        let recipient = view.downgrade();
        let owner = view.entity_id();
        cx.update(|_, cx| {
            view.update(cx, |_view, cx| {
                app.update(cx, |app, cx| {
                    app.defer_profile_completion(
                        saved,
                        owner,
                        move |value, progress, cx| {
                            assert_eq!(value, saved);
                            recipient
                                .update(cx, |view, cx| {
                                    view.backup_profile_result(&profile_id, value, None, progress, cx)
                                })
                                .unwrap();
                            completed.set(true);
                        },
                        cx,
                    );
                    assert!(!invoked.get(), "callback cannot run while book is borrowed");
                });
                assert!(
                    !invoked.get(),
                    "callback cannot reenter the originating phone view"
                );
            })
        });
        cx.run_until_parked();
        assert!(invoked.get());
    }
}

#[gpui::test]
fn phone_handoff_activation_checkbox_defaults_on_and_can_be_unchecked(cx: &mut TestAppContext) {
    use std::{cell::Cell, rc::Rc};
    let (_app, cx, _dir) = setup(cx, vec![]);
    for (unchecked, discard) in [(false, false), (false, true), (true, true)] {
        let submitted = Rc::new(Cell::new(None));
        let result = submitted.clone();
        cx.update(|window, cx| {
            crate::ui::confirm_execution_handoff(
                crate::ui::ExecutionHandoffPrompt {
                    title: "交给手机",
                    description: crate::ui::PHONE_HANDOFF_DESCRIPTION,
                    icon: crate::assets::FunctionIcon::Smartphone,
                    device: "fixture".into(),
                    backup: "backup".into(),
                    activate_on_phone: true,
                    activation_submitted: false,
                },
                window,
                cx,
                move |activate, discard, _, _| result.set(Some((activate, discard))),
            )
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("handoff-activate").is_some());
        if !discard {
            click(cx, "handoff-discard-unbacked");
        }
        if unchecked {
            click(cx, "handoff-activate");
        }
        click(cx, "handoff-confirm");
        assert_eq!(submitted.get(), Some((!unchecked, !unchecked && discard)));
    }
}

#[gpui::test]
fn rv_takeover_confirmation_has_no_backup_reset_checkbox(cx: &mut TestAppContext) {
    use std::{cell::Cell, rc::Rc};
    let (_app, cx, _dir) = setup(cx, vec![]);
    let confirmed = Rc::new(Cell::new(false));
    let receiver = confirmed.clone();
    cx.update(|window, cx| {
        crate::ui::confirm_execution_handoff(
            crate::ui::ExecutionHandoffPrompt {
                title: "交给 RV",
                description: crate::ui::RV_HANDOFF_DESCRIPTION,
                icon: crate::assets::FunctionIcon::Monitor,
                device: "fixture".into(),
                backup: "backup".into(),
                activate_on_phone: false,
                activation_submitted: false,
            },
            window,
            cx,
            move |activate, discard, _, _| {
                assert!(!activate && !discard);
                receiver.set(true);
            },
        )
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("handoff-backup-reset").is_none());
    assert!(cx.debug_bounds("handoff-activate").is_none());
    click(cx, "handoff-confirm");
    assert!(confirmed.get());
}
