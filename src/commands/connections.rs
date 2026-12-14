//! The server's music library (Subsonic) and file host (Zipline or Litterbox), set in /settings with a form
//! each. Passwords and tokens are saved encrypted (see [`crate::secret`]).

use std::collections::HashMap;
use std::sync::Arc;

use serenity::all::{
    ButtonStyle, CreateButton, CreateInputText, CreateLabel, CreateModal, CreateModalComponent, CreateSelectMenu,
    CreateSelectMenuKind, CreateSelectMenuOption, InputTextStyle, LabelComponent, ModalComponent, ModalInteraction,
};

use crate::app::App;
use crate::file_host::{DEFAULT_EXPIRY, FileHost, LITTERBOX_EXPIRIES};
use crate::secret::Secret;
use crate::settings::GuildSettings;
use crate::subsonic::{Login, Subsonic};
use crate::ui::{Block, Responder};

const LIBRARY_ID: &str = "settings:library";
const FILE_HOST_ID: &str = "settings:file_host";
/// Forms have ids "settings-form:<library or file_host>"
pub const FORM_PREFIX: &str = "settings-form:";
const KEEP_SECRET: &str = "Leave empty to keep the current one. Shown while you type.";
const HOSTS: [(&str, &str); 3] =
    [("zipline", "Zipline (your own instance)"), ("litterbox", "Litterbox (no account needed)"), ("none", "None")];

/// The rows of the settings message about the connections, each with its "Edit" button
pub fn blocks(settings: &GuildSettings) -> [Block; 2] {
    let library = settings.library.as_ref().map_or_else(
        || "Not set: songs are only found on Soulseek and YouTube".to_owned(),
        |library| format!("{} (as {})", library.server, library.user),
    );
    let host = settings.file_host.as_ref().map_or_else(|| "Not set".to_owned(), FileHost::describe);
    let edit = |id: &'static str| CreateButton::new(id).label("Edit").style(ButtonStyle::Secondary);
    [
        Block::WithButton(
            format!("**Music library**\n{library}\n-# The Subsonic server songs are played from"),
            edit(LIBRARY_ID),
        ),
        Block::WithButton(
            format!("**File host**\n{host}\n-# Where downloads too large for Discord are uploaded"),
            edit(FILE_HOST_ID),
        ),
    ]
}

/// Opens the form of a connection button; false when the id is not one
pub async fn open_form(responder: &Responder<'_>, settings: &GuildSettings, id: &str) -> bool {
    let form = match id {
        LIBRARY_ID => library_form(settings.library.as_ref()),
        FILE_HOST_ID => file_host_form(settings.file_host.as_ref()),
        _ => return false,
    };
    responder.show_form(form).await;
    true
}

fn library_form(current: Option<&Login>) -> CreateModal<'static> {
    let fields = [
        text_field("Server URL", "server", current.map(|library| library.server.as_str()))
            .description("e.g. https://music.example.com; leave empty to remove the library"),
        text_field("Username", "user", current.map(|library| library.user.as_str())),
        text_field("Password", "password", None).description(KEEP_SECRET),
    ];
    form("library", "Music library (Subsonic)", fields)
}

fn file_host_form(current: Option<&FileHost>) -> CreateModal<'static> {
    let (host, url) = match current {
        Some(FileHost::Zipline { url, .. }) => ("zipline", Some(url.as_str())),
        Some(FileHost::Litterbox { .. }) => ("litterbox", None),
        None => ("none", None),
    };
    let options: Vec<_> = HOSTS
        .into_iter()
        .map(|(value, label)| CreateSelectMenuOption::new(label, value).default_selection(value == host))
        .collect();
    let hosts = CreateSelectMenu::new("host", CreateSelectMenuKind::String { options: options.into() });
    let expiry = current.map_or(DEFAULT_EXPIRY, FileHost::expiry).to_owned();
    let fields = [
        CreateLabel::select_menu("Host", hosts),
        text_field("Keep uploads for", "expiry", Some(&expiry))
            .description("Litterbox: 1h, 12h, 24h or 72h. Zipline: any time, e.g. 7d"),
        text_field("Zipline URL", "url", url).description("Only for Zipline"),
        text_field("Zipline API token", "token", None).description(KEEP_SECRET),
    ];
    form("file_host", "File host", fields)
}

fn form<const N: usize>(name: &str, title: &'static str, fields: [CreateLabel<'static>; N]) -> CreateModal<'static> {
    let components: Vec<_> = fields.into_iter().map(CreateModalComponent::Label).collect();
    CreateModal::new(format!("{FORM_PREFIX}{name}"), title).components(components)
}

fn text_field(label: &'static str, id: &'static str, value: Option<&str>) -> CreateLabel<'static> {
    let mut input = CreateInputText::new(InputTextStyle::Short, id).required(false);
    if let Some(value) = value {
        input = input.value(value.to_owned());
    }
    CreateLabel::input_text(label, input)
}

/// Saves a submitted form; the settings with the change, or why it was not saved
pub async fn save(
    app: &Arc<App>,
    modal: &ModalInteraction,
    mut settings: GuildSettings,
) -> Result<GuildSettings, String> {
    let fields = fields(modal);
    match modal.data.custom_id.strip_prefix(FORM_PREFIX) {
        Some("library") => settings.library = library_of(app, &fields, settings.library.take()).await?,
        Some("file_host") => settings.file_host = file_host_of(&fields, settings.file_host.take())?,
        _ => return Err("Unknown form.".into()),
    }
    Ok(settings)
}

async fn library_of(app: &App, fields: &Fields, current: Option<Login>) -> Result<Option<Login>, String> {
    let server = url(fields, "server")?;
    if server.is_empty() {
        return Ok(None);
    }
    let password = secret(fields, "password", current.map(|library| library.password))
        .ok_or("Enter the password of the library account.")?;
    let library = Login { server, user: field(fields, "user").to_owned(), password };
    if let Err(error) = Subsonic::new(app.http.clone(), library.clone()).ping().await {
        return Err(format!("The library could not be reached with these details: {error}"));
    }
    Ok(Some(library))
}

fn file_host_of(fields: &Fields, current: Option<FileHost>) -> Result<Option<FileHost>, String> {
    let expiry = Some(field(fields, "expiry")).filter(|expiry| !expiry.is_empty()).unwrap_or(DEFAULT_EXPIRY);
    match field(fields, "host") {
        "litterbox" if LITTERBOX_EXPIRIES.contains(&expiry) => Ok(Some(FileHost::Litterbox { expiry: expiry.into() })),
        "litterbox" => Err(format!("Litterbox keeps uploads for {}.", LITTERBOX_EXPIRIES.join(", "))),
        "zipline" => zipline_of(fields, current, expiry).map(Some),
        _ => Ok(None),
    }
}

fn zipline_of(fields: &Fields, current: Option<FileHost>, expiry: &str) -> Result<FileHost, String> {
    let url = Some(url(fields, "url")?).filter(|url| !url.is_empty()).ok_or("Enter the Zipline URL.")?;
    let current_token = match current {
        Some(FileHost::Zipline { token, .. }) => Some(token),
        _ => None,
    };
    let token = secret(fields, "token", current_token).ok_or("Enter the Zipline API token.")?;
    Ok(FileHost::Zipline { url, token, expiry: expiry.into() })
}

type Fields = HashMap<String, String>;

/// The values of a submitted form, by field id
fn fields(modal: &ModalInteraction) -> Fields {
    modal
        .data
        .components
        .iter()
        .filter_map(|component| match component {
            ModalComponent::Label(label) => match &label.component {
                LabelComponent::InputText(input) => Some((input.custom_id.to_string(), input.value.to_string())),
                LabelComponent::SelectMenu(menu) => Some((menu.custom_id.to_string(), menu.values.first()?.clone())),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn field<'a>(fields: &'a Fields, id: &str) -> &'a str {
    fields.get(id).map_or("", |value| value.trim())
}

/// A typed secret, or else the current one
fn secret(fields: &Fields, id: &str, current: Option<Secret>) -> Option<Secret> {
    let typed = Some(field(fields, id)).filter(|value| !value.is_empty());
    typed.map(|value| Secret::new(value.to_owned())).or(current).filter(|secret| !secret.expose().is_empty())
}

/// An http(s) URL without the trailing "/", or empty
fn url(fields: &Fields, id: &str) -> Result<String, String> {
    let url = field(fields, id).trim_end_matches('/');
    if url.is_empty() || url.starts_with("http://") || url.starts_with("https://") {
        Ok(url.to_owned())
    } else {
        Err(format!("{url} is not a web address: it starts with http:// or https://"))
    }
}
