''' Starts Discodrome '''

import asyncio
import logging
import signal

import discord
from discord.ext import commands

import config
import guilds
import logs
import subsonic

logger = logging.getLogger(__name__)

EXTENSIONS = ("extensions.music", "extensions.owner")


class DiscodromeClient(commands.Bot):

    def __init__(self) -> None:
        super().__init__(command_prefix=commands.when_mentioned, intents=discord.Intents.all())

    async def setup_hook(self) -> None:
        ''' Runs after login, before events are dispatched '''
        for extension in EXTENSIONS:
            await self.load_extension(extension)
        await self._check_subsonic()
        asyncio.get_running_loop().add_signal_handler(signal.SIGTERM, lambda: asyncio.create_task(self._shutdown()))

    async def on_ready(self) -> None:
        await self.change_presence(activity=discord.Activity(type=discord.ActivityType.playing, name=config.BOT_STATUS))
        logger.info("Logged in as: %s | Connected guilds: %s | Loaded extensions: %s",
                    self.user, len(self.guilds), list(self.extensions))

    async def _check_subsonic(self) -> None:
        try:
            await subsonic.ping()
            logger.info("Subsonic API is online.")
        except Exception as e:
            logger.error("Subsonic API is unreachable: %s", e)

    async def _shutdown(self) -> None:
        ''' Graceful shutdown on SIGTERM '''
        guilds.save()
        await subsonic.close_session()
        logger.info("Discodrome shutdown complete.")
        await self.close()


if __name__ == "__main__":
    logs.setup_logging()
    guilds.load()
    DiscodromeClient().run(config.DISCORD_BOT_TOKEN, log_handler=None)
