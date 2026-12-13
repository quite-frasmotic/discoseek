'''An extention containing functionality exclusive to the bot owner'''

import logging
from discord.ext import commands
from discodrome import DiscodromeClient
from util import env

logger = logging.getLogger(__name__)

class OwnerCog(commands.Cog):
    ''' A Cog containing owner specific commands, used by mentioning the bot (e.g. "@Discodrome sync") '''
    
    bot: DiscodromeClient
    
    def __init__(self, bot: DiscodromeClient):
        self.bot = bot
    
    async def cog_check(self, ctx: commands.Context):
        return ctx.author.id == env.DISCORD_OWNER_ID

    async def cog_command_error(self, ctx: commands.Context, error: commands.CommandError):
        ''' Tells the user why an owner command did nothing '''
        if isinstance(error, commands.CheckFailure):
            logger.warning("Owner command refused for user %s (DISCORD_OWNER_ID is %s)", ctx.author.id, env.DISCORD_OWNER_ID)
            await ctx.reply("Only the bot owner can use this command.")
        else:
            logger.error("Owner command failed: %s", error)
            await ctx.reply(f"Command failed: {error}")

    @commands.command(name="sync", help="Sync slash commands")
    async def sync(self, ctx: commands.Context):
        await self.bot.sync_command_tree()
        await ctx.reply("Commands synced")

async def setup(bot: DiscodromeClient):
    ''' Setup function for the owner.py cog '''

    await bot.add_cog(OwnerCog(bot))
