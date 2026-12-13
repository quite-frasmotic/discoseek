''' Commands for the bot owner, used by mentioning the bot (e.g. "@Discodrome sync") '''

import logging

import discord
from discord.ext import commands

import config

logger = logging.getLogger(__name__)


class OwnerCog(commands.Cog):

    def __init__(self, bot: commands.Bot) -> None:
        self.bot = bot

    async def cog_check(self, ctx: commands.Context) -> bool:
        return ctx.author.id == config.DISCORD_OWNER_ID

    async def cog_command_error(self, ctx: commands.Context, error: commands.CommandError) -> None:
        if isinstance(error, commands.CheckFailure):
            logger.warning("Owner command refused for user %s (DISCORD_OWNER_ID is %s)",
                           ctx.author.id, config.DISCORD_OWNER_ID)
            await ctx.reply("Only the bot owner can use this command.")
        else:
            logger.error("Owner command failed: %s", error)
            await ctx.reply(f"Command failed: {error}")

    @commands.command(name="sync", help="Sync slash commands")
    async def sync(self, ctx: commands.Context) -> None:
        ''' Syncs the slash commands globally, and to the test guild (where they update immediately) '''
        await self.bot.tree.sync()
        if config.DISCORD_TEST_GUILD:
            guild = discord.Object(config.DISCORD_TEST_GUILD)
            self.bot.tree.copy_global_to(guild=guild)
            await self.bot.tree.sync(guild=guild)
        await ctx.reply("Commands synced")


async def setup(bot: commands.Bot) -> None:
    await bot.add_cog(OwnerCog(bot))
