//! Logging to the console (colored in a terminal or Docker) and to `bot.log`.

use std::io::IsTerminal;
use std::path::Path;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, fmt};

/// Songbird warns about every received control (RTCP) packet it cannot decrypt; the bot does not use them
const DEFAULT_FILTER: &str = "info,serenity=warn,songbird=warn,songbird::driver::tasks::udp_rx=error";
const LOG_FILES_KEPT: usize = 2;

/// Keep the returned guard alive: the log file is written until it is dropped.
pub fn init() -> anyhow::Result<WorkerGuard> {
    let file = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("bot")
        .filename_suffix("log")
        .max_log_files(LOG_FILES_KEPT)
        .build(".")?;
    let (file_writer, guard) = tracing_appender::non_blocking(file);
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER));

    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer().with_ansi(console_supports_color()))
        .with(fmt::layer().with_ansi(false).with_writer(file_writer))
        .init();
    Ok(guard)
}

fn console_supports_color() -> bool {
    std::io::stdout().is_terminal() || Path::new("/.dockerenv").exists()
}
