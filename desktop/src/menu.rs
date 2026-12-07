use crate::{
    config::NAME,
    i18n::{Language, Text},
    updates::Update,
    view::{Action, Icon, View},
};
use std::collections::HashMap;
use tauri::{
    AppHandle,
    image::Image,
    menu::{CheckMenuItem, IsMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu},
    tray::{TrayIcon, TrayIconBuilder},
};

pub struct Tray {
    reader: MenuItem<tauri::Wry>,
    ai: Submenu<tauri::Wry>,
    activity: Submenu<tauri::Wry>,
    action: MenuItem<tauri::Wry>,
    probe: MenuItem<tauri::Wry>,
    channel: MenuItem<tauri::Wry>,
    address: MenuItem<tauri::Wry>,
    startup: MenuItem<tauri::Wry>,
    update: MenuItem<tauri::Wry>,
    items: Menu<tauri::Wry>,
    icon: TrayIcon<tauri::Wry>,
    session_items: HashMap<String, MenuItem<tauri::Wry>>,
    job_items: HashMap<String, MenuItem<tauri::Wry>>,
    empty_ai: MenuItem<tauri::Wry>,
    language_items: Vec<(Language, CheckMenuItem<tauri::Wry>)>,
    localized_items: Vec<(MenuItem<tauri::Wry>, Text)>,
    localized_submenus: Vec<(Submenu<tauri::Wry>, Text)>,
    previous_language: Language,
    previous_icon: Icon,
    activity_attached: bool,
    icons: [Image<'static>; 3],
}

impl Tray {
    pub fn new(app: &AppHandle, language: Language) -> Result<Self, Box<dyn std::error::Error>> {
        let item =
            |id: &str, title, enabled| MenuItem::with_id(app, id, title, enabled, None::<&str>);
        let mut localized_items = Vec::new();
        let mut localized_item = |id, text: Text| -> tauri::Result<_> {
            let entry = item(id, text.in_language(language), true)?;
            localized_items.push((entry.clone(), text));
            Ok(entry)
        };
        let mut localized_submenus = Vec::new();
        let mut localized_submenu = |id,
                                     text: Text,
                                     children: &[&dyn IsMenuItem<tauri::Wry>]|
         -> tauri::Result<_> {
            let entry =
                Submenu::with_id_and_items(app, id, text.in_language(language), true, children)?;
            localized_submenus.push((entry.clone(), text));
            Ok(entry)
        };
        let reader = item("reader", Text::ReaderUnchecked.in_language(language), false)?;
        let empty_ai = item(
            "empty-ai",
            Text::ObservedSessions.in_language(language),
            false,
        )?;
        let ai = Submenu::with_id_and_items(
            app,
            "ai",
            Text::AiWaiting.in_language(language),
            true,
            &[&empty_ai],
        )?;
        let activity = Submenu::with_id(app, "activity", "", true)?;
        let action = item("action", Action::Discover.title(language), true)?;
        let probe = item("probe", Text::ManualCheck.in_language(language), true)?;
        let channel = item("channel", Text::LoadingStatus.in_language(language), false)?;
        let claude = item("config-claude", "Claude Desktop / mcpServers", true)?;
        let vscode = item("config-vscode", "VS Code", true)?;
        let generic = localized_item("config-other", Text::OtherClients)?;
        let copy = localized_submenu("copy", Text::CopyConfig, &[&claude, &vscode, &generic])?;
        let connect = localized_submenu(
            "connect",
            Text::ConnectAi,
            &[
                &copy,
                &localized_item("program", Text::CopyProgram)?,
                &localized_item("help", Text::Help)?,
            ],
        )?;
        let folders = localized_submenu(
            "folders",
            Text::Folders,
            &[
                &localized_item("uploads", Text::Uploads)?,
                &localized_item("exports", Text::Exports)?,
            ],
        )?;
        let address = item(
            "address-display",
            Text::AutoDiscovery.in_language(language),
            false,
        )?;
        let address_menu = localized_submenu(
            "device-address",
            Text::ReaderAddress,
            &[
                &address,
                &localized_item("address-clipboard", Text::AddressClipboard)?,
                &localized_item("address-reset", Text::AddressReset)?,
            ],
        )?;
        let language_items = Language::ALL
            .into_iter()
            .map(|option| {
                let (id, title) = option.menu_option();
                let item =
                    CheckMenuItem::with_id(app, id, title, true, option == language, None::<&str>)?;
                Ok((option, item))
            })
            .collect::<tauri::Result<Vec<_>>>()?;
        let language_children: Vec<&dyn IsMenuItem<tauri::Wry>> = language_items
            .iter()
            .map(|(_, item)| item as &dyn IsMenuItem<tauri::Wry>)
            .collect();
        let language_menu = localized_submenu("language", Text::LanguageMenu, &language_children)?;
        let startup = item("startup", Text::StartAtLogin.in_language(language), true)?;
        let options = localized_submenu(
            "options",
            Text::Settings,
            &[
                &language_menu,
                &address_menu,
                &startup,
                &localized_item("diagnostic", Text::CopyDiagnostics)?,
            ],
        )?;
        let update = item("updates", Text::UpdateCheck.in_language(language), true)?;
        let items = Menu::with_items(
            app,
            &[
                &reader,
                &ai,
                &action,
                &probe,
                &channel,
                &PredefinedMenuItem::separator(app)?,
                &connect,
                &folders,
                &options,
                &PredefinedMenuItem::separator(app)?,
                &update,
                &localized_item("quit", Text::Quit)?,
            ],
        )?;
        #[cfg(not(windows))]
        let icons = [
            image(include_bytes!("../icons/tray-idle.png"))?,
            image(include_bytes!("../icons/tray-activity.png"))?,
            image(include_bytes!("../icons/tray-warning.png"))?,
        ];
        #[cfg(windows)]
        let icons = [
            image(include_bytes!("../icons/win-tray-idle.png"))?,
            image(include_bytes!("../icons/win-tray-activity.png"))?,
            image(include_bytes!("../icons/win-tray-warning.png"))?,
        ];
        let icon = TrayIconBuilder::with_id("crosspoint-reader")
            .icon(icons[0].clone())
            .icon_as_template(cfg!(target_os = "macos"))
            .tooltip(NAME)
            .menu(&items)
            .show_menu_on_left_click(true)
            .on_menu_event(|app, event| crate::on_menu(app, event.id().as_ref()))
            .build(app)?;
        Ok(Self {
            reader,
            ai,
            activity,
            action,
            probe,
            channel,
            address,
            startup,
            update,
            items,
            icon,
            session_items: HashMap::new(),
            job_items: HashMap::new(),
            empty_ai,
            language_items,
            localized_items,
            localized_submenus,
            previous_language: language,
            previous_icon: Icon::Idle,
            activity_attached: false,
            icons,
        })
    }

    pub fn reader_title(&self) -> tauri::Result<String> {
        self.reader.text()
    }

    pub fn apply(
        &mut self,
        app: &AppHandle,
        view: &View,
        address: Option<&str>,
        startup: Option<bool>,
        update: &Update,
    ) {
        let language = view.language;
        if language != self.previous_language {
            for (item, text) in &self.localized_items {
                let _ = item.set_text(text.in_language(language));
            }
            for (submenu, text) in &self.localized_submenus {
                let _ = submenu.set_text(text.in_language(language));
            }
            let _ = self
                .empty_ai
                .set_text(Text::ObservedSessions.in_language(language));
            self.previous_language = language;
        }
        for (option, item) in &self.language_items {
            let _ = item.set_checked(language == *option);
        }
        let _ = self.reader.set_text(&view.reader);
        let _ = self.ai.set_text(&view.ai);
        let _ = self.action.set_text(view.action.title(language));
        let _ = self.action.set_enabled(
            !matches!(view.action, Action::Check | Action::Discover) || view.can_probe,
        );
        let probe = if view.probing {
            Text::Checking
        } else if view.can_probe {
            Text::ManualCheck
        } else {
            Text::WaitForTransfer
        };
        let _ = self.probe.set_text(probe.in_language(language));
        let _ = self.probe.set_enabled(view.can_probe);
        let _ = self.channel.set_text(if view.channel_notice.is_empty() {
            Text::ObservedSessions.in_language(language)
        } else {
            &view.channel_notice
        });
        let address = address.unwrap_or_else(|| Text::AutoDiscovery.in_language(language));
        let _ = self
            .address
            .set_text((language.phrases().current_address)(address));
        let startup = match startup {
            Some(true) => Text::StartupOn,
            Some(false) => Text::StartupOff,
            None => Text::StartAtLogin,
        };
        let _ = self.startup.set_text(startup.in_language(language));
        let _ = self.update.set_text(update.title(language));
        let _ = self.update.set_enabled(!matches!(update, Update::Checking));
        sync_rows(app, &self.ai, &mut self.session_items, &view.sessions);
        if view.activity.is_empty() {
            if self.activity_attached && self.items.remove(&self.activity).is_ok() {
                self.activity_attached = false;
            }
        } else {
            let _ = self.activity.set_text(&view.activity);
            sync_rows(app, &self.activity, &mut self.job_items, &view.jobs);
            if !self.activity_attached && self.items.insert(&self.activity, 2).is_ok() {
                self.activity_attached = true;
            }
        }
        if view.icon != self.previous_icon {
            let index = match view.icon {
                Icon::Idle => 0,
                Icon::Activity => 1,
                Icon::Warning => 2,
            };
            #[cfg(target_os = "macos")]
            let result = self
                .icon
                .set_icon_with_as_template(Some(self.icons[index].clone()), true);
            #[cfg(not(target_os = "macos"))]
            let result = self.icon.set_icon(Some(self.icons[index].clone()));
            if result.is_ok() {
                self.previous_icon = view.icon;
            }
        }
        let _ = self
            .icon
            .set_tooltip(Some(format!("{}\n{}", view.reader, view.ai)));
    }
}

fn sync_rows(
    app: &AppHandle,
    menu: &Submenu<tauri::Wry>,
    rows: &mut HashMap<String, MenuItem<tauri::Wry>>,
    values: &[(String, String)],
) {
    rows.retain(|id, row| {
        if values.iter().any(|(key, _)| key == id) {
            true
        } else {
            let _ = menu.remove(row);
            false
        }
    });
    for (id, title) in values {
        if let Some(row) = rows.get(id) {
            let _ = row.set_text(title);
        } else if let Ok(row) = MenuItem::with_id(app, id, title, false, None::<&str>)
            && menu.append(&row).is_ok()
        {
            rows.insert(id.clone(), row);
        }
    }
}

fn image(bytes: &[u8]) -> image::ImageResult<Image<'static>> {
    let rgba = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)?.into_rgba8();
    let (width, height) = rgba.dimensions();
    Ok(Image::new_owned(rgba.into_raw(), width, height))
}
