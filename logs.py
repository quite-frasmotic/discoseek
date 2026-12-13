''' Logging to the console (colored when it is a terminal or Docker) and to bot.log '''

import logging
import logging.handlers
import os
import sys

DATE_FORMAT = "%Y-%m-%d %H:%M:%S"
LOG_FILE_MAX_BYTES = 10 * 1024 * 1024


class ColorFormatter(logging.Formatter):
    LEVEL_COLORS = {
        logging.DEBUG: "\x1b[40;1m",
        logging.INFO: "\x1b[34;1m",
        logging.WARNING: "\x1b[33;1m",
        logging.ERROR: "\x1b[31m",
        logging.CRITICAL: "\x1b[41m",
    }
    FORMATTERS = {
        level: logging.Formatter(
            f"\x1b[30;1m%(asctime)s\x1b[0m {color}%(levelname)-8s\x1b[0m \x1b[35m%(name)s\x1b[0m %(message)s",
            DATE_FORMAT)
        for level, color in LEVEL_COLORS.items()
    }

    def format(self, record: logging.LogRecord) -> str:
        formatter = self.FORMATTERS.get(record.levelno, self.FORMATTERS[logging.DEBUG])
        if record.exc_info:
            record.exc_text = f"\x1b[31m{formatter.formatException(record.exc_info)}\x1b[0m"
        output = formatter.format(record)
        record.exc_text = None
        return output


def _supports_color() -> bool:
    return sys.stdout.isatty() or os.path.exists("/.dockerenv")


def setup_logging() -> None:
    plain = logging.Formatter("[{asctime}] [{levelname:<8}] {name}: {message}", DATE_FORMAT, style="{")

    file_handler = logging.handlers.RotatingFileHandler(
        "bot.log", encoding="utf-8", maxBytes=LOG_FILE_MAX_BYTES, backupCount=1)
    file_handler.setFormatter(plain)

    stream_handler = logging.StreamHandler(sys.stdout)
    stream_handler.setFormatter(ColorFormatter() if _supports_color() else plain)

    root = logging.getLogger()
    root.setLevel(logging.INFO)
    root.addHandler(stream_handler)
    root.addHandler(file_handler)
