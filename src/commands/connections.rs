//! The server's music library (Subsonic) and file host (Zipline), set in /settings with a form each.
//! Passwords and tokens are kept as typed (Subsonic needs the password itself), in the saved settings.

use std::collections::HashMap;
use std::sync::Arc;

use serenity::all::{
    ButtonStyle, CreateButton, CreateInputText, CreateLabel, CreateModal, CreateModalComponent, CreateSelectMenu,
    CreateSelectMenuKind, CreateSelectMenuOption, InputTextStyle, LabelComponent, ModalComponent, ModalInteraction,
};

use crate::app::App;
use crate::config::{AuthMode, DEFAULT_ZIPLINE_EXPIRY, SubsonicConfig, ZiplineConfig};
use crate::settings::GuildSettings;
use crate::subsonic::Subsonic;
use crate::ui::Responder;

const LIBRARY_ID: &str = "settings:library";
const ZIPLINE_ID: &str = "settings:zipline";
/// Forms have ids "settings-form:<library or zipline>"
pub const FORM_PREFIX: &str = "settings-form:";
const KEEP_SECRET: &str = "Leave empty to keep the current one. Shown while you type.";

pub fn buttons() -> [CreateButton<'static>; 2] {
    let button = |id: &'static str, label: &'static str| CreateButton::new(id).label(label).style(ButtonStyle::Primary);
    [button(LIBRARY_ID, "Music library"), button(ZIPLINE_ID, "File host")]
}

/// The lines of the settings message about the connections
pub fn describe(settings: &GuildSettings) -> [String; 2] {
    let library = settings.library.as_ref().map_or_else(
        || "Not set: the bot's default library, if it has one".to_owned(),
        |library| format!("{} (as {})", library.server, library.user),
    );
    let zipline = settings.zipline.as_ref().map_or_else(
        || "Not set: the bot's default file host, if it has one".to_owned(),
        |zipline| format!("{} (uploads kept {})", zipline.url, zipline.expiry),
    );
    [
        format!("**Music library**: {library}\nThe Subsonic server songs are played from"),
        format!("**File host**: {zipline}\nThe Zipline server for downloads too large for Discord"),
    ]
}

/// Opens the form of a connection button; false when the id is not one
pub async fn open_form(responder: &Responder<'_>, settings: &GuildSettings, id: &str) -> bool {
    let form = match id {
        LIBRARY_ID => library_form(settings.library.as_ref()),
        ZIPLINE_ID => zipline_form(settings.zipline.as_ref()),
        _ => return false,
    };
    responder.show_form(form).await;
    true
}

fn library_form(current: Option<&SubsonicConfig>) -> CreateModal<'static> {
    let plaintext = current.is_some_and(|library| library.auth == AuthMode::Plaintext);
    let auth = CreateSelectMenu::new(
        "auth",
        CreateSelectMenuKind::String {
            options: vec![
                CreateSelectMenuOption::new("Token (most servers)", "token").default_selection(!plaintext),
                CreateSelectMenuOption::new("Plain password", "plaintext").default_selection(plaintext),
            ]
            .into(),
        },
    );
    let fields = [
        text_field("Server URL", "server", current.map(|library| library.server.as_str()))
            .description("e.g. https://music.example.com; leave empty to use the bot's default library"),
        text_field("Username", "user", current.map(|library| library.user.as_str())),
        text_field("Password", "password", None).description(KEEP_SECRET),
        CreateLabel::select_menu("Sign-in method", auth),
    ];
    form("library", "Music library (Subsonic)", fields)
}

fn zipline_form(current: Option<&ZiplineConfig>) -> CreateModal<'static> {
    let fields = [
        text_field("Zipline URL", "url", current.map(|zipline| zipline.url.as_str()))
            .description("Leave empty to use the bot's default file host"),
        text_field("API token", "token", None).description(KEEP_SECRET),
        text_field("Keep uploads for", "expiry", Some(current.map_or(DEFAULT_ZIPLINE_EXPIRY, |z| z.expiry.as_str())))
            .description("e.g. 1h, 1d or 7d"),
    ];
    form("zipline", "File host (Zipline)", fields)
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
        Some("zipline") => settings.zipline = zipline_of(&fields, settings.zipline.take())?,
        _ => return Err("Unknown form.".into()),
    }
    Ok(settings)
}

async fn library_of(
    app: &App,
    fields: &Fields,
    current: Option<SubsonicConfig>,
) -> Result<Option<SubsonicConfig>, String> {
    let server = url(fields, "server")?;
    if server.is_empty() {
        return Ok(None);
    }
    let password = secret(fields, "password", current.map(|library| library.password))
        .ok_or("Enter the password of the library account.")?;
    let auth = if field(fields, "auth") == "plaintext" { AuthMode::Plaintext } else { AuthMode::Token };
    let library = SubsonicConfig { server, user: field(fields, "user").to_owned(), password, auth };
    if let Err(error) = Subsonic::new(app.http.clone(), library.clone()).ping().await {
        return Err(format!("The library could not be reached with these details: {error}"));
    }
    Ok(Some(library))
}

fn zipline_of(fields: &Fields, current: Option<ZiplineConfig>) -> Result<Option<ZiplineConfig>, String> {
    let url = url(fields, "url")?;
    if url.is_empty() {
        return Ok(None);
    }
    let token = secret(fields, "token", current.map(|zipline| zipline.token)).ok_or("Enter the API token.")?;
    let expiry = Some(field(fields, "expiry")).filter(|expiry| !expiry.is_empty()).unwrap_or(DEFAULT_ZIPLINE_EXPIRY);
    Ok(Some(ZiplineConfig { url, token, expiry: expiry.to_owned() }))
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
fn secret(fields: &Fields, id: &str, current: Option<String>) -> Option<String> {
    Some(field(fields, id)).filter(|value| !value.is_empty()).map(str::to_owned).or(current)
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
