mod config;
mod i18n;
#[cfg(target_os = "macos")]
mod instance;
mod menu;
mod probe;
mod updates;
mod view;

use config::{LEGACY_APP_NAME, NAME, Paths, Preferences};
use crosspoint_desktop_status::{Device, Reachability, now, scan};
use i18n::{Language, Text};
use probe::ProbeError;
use std::{
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
use tauri::{AppHandle, Manager, RunEvent};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
use tauri_plugin_opener::OpenerExt;
use tokio_util::sync::CancellationToken;
use updates::Update;
use view::{Action, Aggregate, Inputs, View};

struct Shared {
    paths: Paths,
    state: Mutex<State>,
    shutdown: CancellationToken,
    editing_address: Mutex<()>,
    preferences_io: Mutex<()>,
    refresh: mpsc::SyncSender<()>,
}

struct State {
    preferences: Preferences,
    manual: Option<Device>,
    probe_message: Option<(i64, Text)>,
    report_probe: bool,
    probing: bool,
    view: Option<View>,
    startup: Option<bool>,
    update: Update,
}

type SharedState = Arc<Shared>;

pub fn run() {
    let check_reader = std::env::args_os()
        .skip(1)
        .any(|arg| arg == "--check-reader");
    #[cfg(target_os = "macos")]
    let Some(instance) =
        instance::Instance::start(check_reader).expect("Could not open single-instance channel")
    else {
        return;
    };
    let builder = tauri::Builder::default();
    #[cfg(not(target_os = "macos"))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _| {
        if args.iter().skip(1).any(|arg| arg == "--check-reader") {
            check_from_reopen(app);
        } else {
            already_running(app);
        }
    }));
    let app = builder
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .app_name(LEGACY_APP_NAME)
                .build(),
        )
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let paths = Paths::new(app.handle())?;
            let preferences = Preferences::read(&paths.preferences);
            let tray = Arc::new(Mutex::new(menu::Tray::new(
                app.handle(),
                preferences.language,
            )?));
            let (refresh, refreshed) = mpsc::sync_channel(1);
            let shared = Arc::new(Shared {
                paths,
                state: Mutex::new(State {
                    preferences,
                    manual: None,
                    probe_message: None,
                    report_probe: false,
                    probing: false,
                    view: None,
                    startup: None,
                    update: Update::Idle,
                }),
                shutdown: CancellationToken::new(),
                editing_address: Mutex::new(()),
                preferences_io: Mutex::new(()),
                refresh,
            });
            app.manage(shared.clone());
            #[cfg(target_os = "macos")]
            {
                let socket = instance.socket.try_clone()?;
                app.manage(instance);
                let app = app.handle().clone();
                let shutdown = shared.shutdown.clone();
                tauri::async_runtime::spawn(async move {
                    if let Ok(socket) = tokio::net::UnixDatagram::from_std(socket) {
                        let mut message = [0; 4];
                        loop {
                            tokio::select! {
                                received = socket.recv(&mut message) => match received {
                                    Ok(4) if &message == b"open" => already_running(&app),
                                    Ok(4) if &message == b"scan" => check_from_reopen(&app),
                                    Ok(_) => {},
                                    Err(_) => break,
                                },
                                _ = shutdown.cancelled() => break,
                            }
                        }
                    }
                });
            }
            let handle = app.handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                monitor(handle, shared, tray, check_reader, refreshed)
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Could not start CrossPoint MCP");

    app.run(|app, event| match event {
        RunEvent::ExitRequested {
            code: None, api, ..
        } => api.prevent_exit(),
        RunEvent::ExitRequested { .. } => app.state::<SharedState>().shutdown.cancel(),
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => already_running(app),
        _ => {}
    });
}

fn monitor(
    app: AppHandle,
    shared: SharedState,
    tray: Arc<Mutex<menu::Tray>>,
    check_reader: bool,
    refreshed: mpsc::Receiver<()>,
) {
    let prepared = shared.paths.prepare().is_ok();
    let startup = app.autolaunch().is_enabled().ok();
    let welcome = {
        let _write = shared.preferences_io.lock().unwrap();
        let mut preferences = Preferences::read(&shared.paths.preferences);
        let welcome = if prepared && !preferences.first_launch_seen {
            preferences.first_launch_seen = true;
            preferences.save(&shared.paths.preferences).is_ok()
        } else {
            false
        };
        let mut state = shared.state.lock().unwrap();
        state.preferences = preferences;
        state.startup = startup;
        welcome
    };
    if welcome {
        notice(&app, Text::Welcome);
    }
    if check_reader {
        check_from_reopen(&app);
    }
    let mut aggregate = Aggregate::default();
    let mut saved_reader = shared.paths.last_reader();
    aggregate.last_seen = saved_reader.clone();
    let mut previous = None;
    let mut refresh = false;
    while !shared.shutdown.is_cancelled() {
        let scan_result = scan(&shared.paths.runtime);
        let channel_ok = scan_result.is_ok() && shared.paths.runtime.is_dir();
        let mut future = false;
        if let Ok(scan) = scan_result {
            future = scan.future_version;
            aggregate.update(scan);
        }
        let (data, report_probe) = {
            let mut state = shared.state.lock().unwrap();
            let view = aggregate.view(
                Inputs {
                    language: state.preferences.language,
                    manual: state.manual.as_ref(),
                    probe_message: state.probe_message,
                    probing: state.probing,
                    channel_ok,
                },
                future,
            );
            state.view = Some(view.clone());
            let report_probe = !state.probing && std::mem::take(&mut state.report_probe);
            (
                (
                    view,
                    state.preferences.address.clone(),
                    state.startup,
                    state.update.clone(),
                ),
                report_probe,
            )
        };
        if let Some(device) = &aggregate.last_seen
            && saved_reader.as_ref() != Some(device)
            && shared.paths.remember_reader(device).is_ok()
        {
            saved_reader = Some(device.clone());
        }
        if refresh || report_probe || previous.as_ref() != Some(&data) {
            previous = Some(data.clone());
            let tray = tray.clone();
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                let (view, address, startup, update) = data;
                let title = {
                    let mut tray = tray.lock().unwrap();
                    tray.apply(&handle, &view, address.as_deref(), startup, &update);
                    report_probe.then(|| tray.reader_title().unwrap_or(view.reader))
                };
                if let Some(title) = title {
                    message(&handle, &title);
                }
            });
        }
        refresh = refreshed.recv_timeout(Duration::from_secs(1)).is_ok();
    }
}

fn on_menu(app: &AppHandle, id: &str) {
    let shared = app.state::<SharedState>().inner().clone();
    if shared.shutdown.is_cancelled() {
        return;
    }
    if let Some(selected) = Language::from_menu_id(id) {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let result = edit_preferences(&shared, |preferences| preferences.language = selected);
            // Native checkboxes toggle on click. Reapply the saved selection even on failure.
            let _ = shared.refresh.try_send(());
            if result.is_err() {
                notice(&app, Text::SaveLanguageFailed);
            }
        });
        return;
    }
    match id {
        "quit" => {
            shared.shutdown.cancel();
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                while shared.state.lock().unwrap().probing {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                app.exit(0);
            });
        }
        "probe" => start_probe(app, shared, false),
        "action" => {
            let action = shared
                .state
                .lock()
                .unwrap()
                .view
                .as_ref()
                .map(|view| view.action)
                .unwrap_or(Action::Discover);
            match action {
                Action::Discover | Action::Check => start_probe(app, shared, false),
                Action::Select => {
                    copy_text(app, Text::SelectInstructions.in_language(language(app)))
                }
                Action::Verify => {
                    copy_text(app, Text::VerifyInstructions.in_language(language(app)))
                }
                Action::Confirm => {
                    copy_text(app, Text::ConfirmInstructions.in_language(language(app)))
                }
                Action::OpenUploads => open_folder(app, shared.paths.uploads.clone()),
            }
        }
        "help" => notice(app, Text::HelpInstructions),
        "uploads" => open_folder(app, shared.paths.uploads.clone()),
        "exports" => open_folder(app, shared.paths.exports.clone()),
        "config-claude" | "config-vscode" | "config-other" | "program" => {
            let app = app.clone();
            let id = id.to_owned();
            tauri::async_runtime::spawn(async move {
                let program =
                    match tauri::async_runtime::spawn_blocking(|| config::program(true)).await {
                        Ok(Ok(program)) => program,
                        Ok(Err(error)) => {
                            notice(&app, error);
                            return;
                        }
                        Err(_) => return,
                    };
                let prefs = shared.state.lock().unwrap().preferences.clone();
                match probe::validate(&program, &shared.paths, &prefs, shared.shutdown.clone())
                    .await
                {
                    Ok(()) if id == "program" => {
                        copy_text(&app, program.to_string_lossy().into_owned())
                    }
                    Ok(()) => copy_text(
                        &app,
                        config::client_config(&id, &program, &shared.paths, &prefs),
                    ),
                    Err(ProbeError::Cancelled) => {}
                    Err(_) => notice(&app, Text::HelperStartFailed),
                }
            });
        }
        "address-clipboard" | "address-reset" => {
            let app = app.clone();
            let from_clipboard = id == "address-clipboard";
            tauri::async_runtime::spawn_blocking(move || {
                set_address(&app, &shared, from_clipboard)
            });
        }
        "startup" => {
            let app = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let launch = app.autolaunch();
                let result = launch.is_enabled().and_then(|enabled| {
                    if enabled {
                        launch.disable()
                    } else {
                        launch.enable()
                    }
                });
                shared.state.lock().unwrap().startup = launch.is_enabled().ok();
                if result.is_err() {
                    notice(&app, Text::StartupFailed);
                }
            });
        }
        "diagnostic" => {
            let text = shared
                .state
                .lock()
                .unwrap()
                .view
                .as_ref()
                .map(|view| view.diagnostic.clone());
            if let Some(text) = text {
                copy_text(app, text);
            }
        }
        "updates" => check_updates(app, shared),
        _ => {}
    }
}

fn already_running(app: &AppHandle) {
    let handle = app.clone();
    let language = language(app);
    app.dialog()
        .message(Text::AlreadyRunning.in_language(language))
        .title(NAME)
        .buttons(dialog_buttons(language, Text::Discover, Text::Close))
        .show(move |confirmed| {
            if confirmed {
                check_from_reopen(&handle);
            }
        });
}

fn check_from_reopen(app: &AppHandle) {
    if let Some(shared) = app.try_state::<SharedState>() {
        start_probe(app, shared.inner().clone(), true);
    }
}

fn language(app: &AppHandle) -> Language {
    app.try_state::<SharedState>()
        .map(|shared| shared.state.lock().unwrap().preferences.language)
        .unwrap_or_default()
}

fn dialog_buttons(language: Language, accept: Text, cancel: Text) -> MessageDialogButtons {
    MessageDialogButtons::OkCancelCustom(
        accept.in_language(language).into(),
        cancel.in_language(language).into(),
    )
}

fn notice(app: &AppHandle, text: Text) {
    message(app, text.in_language(language(app)));
}

fn message(app: &AppHandle, body: &str) {
    app.dialog()
        .message(body)
        .title(NAME)
        .buttons(MessageDialogButtons::OkCustom(
            Text::Ok.in_language(language(app)).into(),
        ))
        .show(|_| {});
}

fn edit_preferences(shared: &Shared, edit: impl FnOnce(&mut Preferences)) -> std::io::Result<()> {
    let _write = shared.preferences_io.lock().unwrap();
    let path = &shared.paths.preferences;
    let mut preferences = Preferences::read(path);
    edit(&mut preferences);
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    crosspoint_desktop_status::private_dir(parent)?;
    preferences.save(path)?;
    let mut state = shared.state.lock().unwrap();
    if state.preferences.address != preferences.address {
        state.manual = None;
        state.probe_message = None;
    }
    state.preferences = preferences;
    let _ = shared.refresh.try_send(());
    Ok(())
}

fn copy_text(app: &AppHandle, text: impl Into<String>) {
    let app = app.clone();
    let text = text.into();
    tauri::async_runtime::spawn_blocking(move || {
        if app.clipboard().write_text(text).is_err() {
            notice(&app, Text::ClipboardWriteFailed);
        }
    });
}

fn set_address(app: &AppHandle, shared: &Shared, from_clipboard: bool) {
    let Ok(_edit) = shared.editing_address.try_lock() else {
        return;
    };
    let address = if from_clipboard {
        let Some(address) = app
            .clipboard()
            .read_text()
            .ok()
            .and_then(|text| config::parse_address(&text))
        else {
            notice(app, Text::InvalidAddress);
            return;
        };
        let language = language(app);
        let accepted = app
            .dialog()
            .message((language.phrases().confirm_address)(&address))
            .title(NAME)
            .buttons(dialog_buttons(language, Text::Ok, Text::Cancel))
            .blocking_show();
        if !accepted {
            return;
        }
        Some(address)
    } else {
        None
    };
    let text = if edit_preferences(shared, |preferences| preferences.address = address).is_ok() {
        Text::AddressChanged
    } else {
        Text::SaveAddressFailed
    };
    notice(app, text);
}

fn open_folder(app: &AppHandle, path: std::path::PathBuf) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if crosspoint_desktop_status::private_dir(&path).is_err()
            || app
                .opener()
                .open_path(path.to_string_lossy().into_owned(), None::<&str>)
                .is_err()
        {
            notice(&app, Text::OpenFolderFailed);
        }
    });
}

fn start_probe(app: &AppHandle, shared: SharedState, report: bool) {
    let preferences = {
        let mut state = shared.state.lock().unwrap();
        if state.probing {
            state.report_probe |= report;
            return;
        }
        if shared.shutdown.is_cancelled() || state.view.as_ref().is_some_and(|view| !view.can_probe)
        {
            drop(state);
            if report && !shared.shutdown.is_cancelled() {
                notice(app, Text::ReaderBusy);
            }
            return;
        }
        state.report_probe = report;
        state.probing = true;
        state.probe_message = None;
        state.preferences.clone()
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = match tauri::async_runtime::spawn_blocking(|| config::program(false)).await {
            Ok(Ok(program)) => {
                probe::check(
                    &program,
                    &shared.paths,
                    &preferences,
                    shared.shutdown.clone(),
                )
                .await
            }
            Ok(Err(error)) => {
                notice(&app, error);
                Err(ProbeError::Spawn)
            }
            Err(_) => Err(ProbeError::Spawn),
        };
        let mut state = shared.state.lock().unwrap();
        state.probing = false;
        if state.preferences.address != preferences.address {
            return;
        }
        match result {
            Ok(device) => {
                if matches!(
                    device.reachability,
                    Reachability::NotFound | Reachability::Unreachable
                ) {
                    state.probe_message = Some((device.observed_at, Text::ProbeMissing));
                }
                state.manual = Some(device);
            }
            Err(ProbeError::Cancelled) => {}
            Err(ProbeError::Timeout) => {
                state.probe_message = Some((now(), Text::ProbeTimeout));
            }
            Err(ProbeError::Spawn | ProbeError::Protocol) => {
                state.probe_message = Some((now(), Text::ProbeFailed));
            }
        }
    });
}

fn check_updates(app: &AppHandle, shared: SharedState) {
    {
        let mut state = shared.state.lock().unwrap();
        match state.update {
            Update::Checking => return,
            Update::Available(_) => {
                let app = app.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let language = language(&app);
                    if app
                        .dialog()
                        .message(Text::UpdatePrompt.in_language(language))
                        .title(NAME)
                        .buttons(dialog_buttons(language, Text::Ok, Text::Cancel))
                        .blocking_show()
                        && app
                            .opener()
                            .open_url(updates::DOWNLOADS, None::<&str>)
                            .is_err()
                    {
                        notice(&app, Text::DownloadPageFailed);
                    }
                });
                return;
            }
            _ => state.update = Update::Checking,
        }
    }
    tauri::async_runtime::spawn(async move {
        let update = updates::check().await;
        shared.state.lock().unwrap().update = update;
    });
}
