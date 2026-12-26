"""A Discord-bot-style command handler for Rove (no Discord library needed to try it).

    export ROVE_API_KEY=rove_...
    python discord_bot.py                 # type commands like "!status" at the prompt

Commands:
    !status                       session and clients
    !clients                      the client list
    !launch <place> <account>...  join a game
    !sandbox [n]                  start sandbox clients
    !run <client|all> <luau>      run Luau and show the result
    !stop <client|all>            stop clients
    !logs <client> [n]            the last lines a client printed
    !jump <client> / !walk <client> <seconds>   player input

To run it as a real bot with discord.py (pip install discord.py):

    import os
    import discord
    from discord_bot import Commands

    OWNER = int(os.environ["DISCORD_OWNER_ID"])  # your own Discord user id
    intents = discord.Intents.default(); intents.message_content = True
    bot = discord.Client(intents=intents)
    commands = Commands()

    @bot.event
    async def on_message(message):
        # Whoever can give these commands drives your Rove: launches with your accounts and runs
        # any Luau in them. Answer only yourself (or a list of people you trust).
        if message.author.bot or message.author.id != OWNER or not message.content.startswith("!"):
            return
        await message.channel.send(await commands.handle(message.content))

    bot.run(os.environ["DISCORD_TOKEN"])
"""

from __future__ import annotations

import asyncio
import shlex
from typing import Awaitable, Callable, Dict, List, Optional

from rove import (
    AsyncRove,
    ClientEndedError,
    InputError,
    JobTimeoutError,
    RoveError,
    SessionError,
)

Handler = Callable[[List[str]], Awaitable[str]]


def clip(text: str, limit: int = 1900) -> str:
    """Discord messages are at most 2000 characters."""
    return text if len(text) <= limit else text[: limit - 1] + "…"


class Commands:
    def __init__(self, rove: Optional[AsyncRove] = None) -> None:
        self.rove = rove or AsyncRove(user_agent="discord-bot-example/1.0")
        self.table: Dict[str, Handler] = {
            "status": self.status,
            "clients": self.clients,
            "launch": self.launch,
            "sandbox": self.sandbox,
            "run": self.run,
            "stop": self.stop,
            "logs": self.logs,
            "jump": self.jump,
            "walk": self.walk,
            "help": self.help,
        }

    async def handle(self, text: str) -> str:
        """One message in, one reply out. Every Rove error becomes a readable reply."""
        name, _, rest = text.strip().lstrip("!").partition(" ")
        fn = self.table.get(name.lower())
        if fn is None:
            return f"Unknown command !{name}. Try !help"
        try:
            # !run keeps its Luau exactly as typed (quotes and all); the rest split like a shell.
            args = [rest] if fn == self.run else shlex.split(rest)
        except ValueError as err:
            return f"Couldn't read that: {err}"
        try:
            return clip(await fn(args))
        except SessionError:
            return "Your Rove session isn't open: open play.rove.wtf signed in with Discord, then try again."
        except JobTimeoutError as err:
            return f"Still running after the wait; job {err.job.id}"
        except (InputError, ClientEndedError) as err:
            return f"Couldn't: {err.message}"
        except RoveError as err:
            return f"Rove said no: {err.message}"
        except (ValueError, TypeError, IndexError) as err:
            return f"Bad arguments: {err}"

    async def help(self, args: List[str]) -> str:
        return "Commands: " + ", ".join(f"!{k}" for k in self.table)

    async def status(self, args: List[str]) -> str:
        s = await self.rove.status()
        if not s.session.active:
            return "No session linked: open play.rove.wtf"
        return f"Session up: {s.session.running}/{s.session.max_clients} clients running ({s.key.name})"

    async def clients(self, args: List[str]) -> str:
        rows = [f"#{c.id} {c.label or '?'}: {c.state} ({c.status})" + (f" place {c.game.place_id}" if c.game.place_id else "") for c in await self.rove.clients.list()]
        return "\n".join(rows) or "No clients"

    async def launch(self, args: List[str]) -> str:
        place, accounts = int(args[0]), args[1:]
        result = await self.rove.clients.launch(place, accounts=accounts)
        return f"Launching {result.expected} client(s) into {place}: {result.client_ids or 'starting...'}"

    async def sandbox(self, args: List[str]) -> str:
        n = int(args[0]) if args else 1
        result = await self.rove.clients.launch(sandbox=True if n == 1 else n, wait=True)
        return "Ready: " + ", ".join(f"#{c.id}" for c in result.clients)

    async def run(self, args: List[str]) -> str:
        which, _, source = args[0].strip().partition(" ")  # "!run <client|all> <luau>"
        target = "all" if which == "all" else [int(x) for x in which.split(",")]
        job = await self.rove.execute(source, target, timeout=30)
        lines = []
        for run in job.clients:
            shown = run.error if run.status == "error" else ", ".join(f"{v.type} {v.value}" for v in run.values) or "(nothing)"
            out = "; ".join(line.text for line in run.output[-3:])
            lines.append(f"#{run.client} {run.status}: {shown}" + (f"\n  printed: {out}" if out else ""))
        return "\n".join(lines)

    async def stop(self, args: List[str]) -> str:
        which = "all" if not args or args[0] == "all" else [int(x) for x in args[0].split(",")]
        stopped = await self.rove.clients.stop(which)
        return f"Stopping {stopped}" if stopped else "Nothing was running"

    async def logs(self, args: List[str]) -> str:
        lines = await self.rove.logs.tail(int(args[0]), int(args[1]) if len(args) > 1 else 10)
        return "\n".join(f"[{line.level}] {line.text}" for line in lines) or "No output yet"

    async def jump(self, args: List[str]) -> str:
        result = await self.rove.client(int(args[0])).jump()
        return f"Jumped {result.rise:.1f} studs ({' > '.join(result.states)})" if result.jumped else "Didn't leave the ground"

    async def walk(self, args: List[str]) -> str:
        result = await self.rove.client(int(args[0])).move("forward", float(args[1]) if len(args) > 1 else 2.0)
        return f"Walked {result.horizontal:.1f} studs" + (" (and died)" if result.died else "")


async def repl() -> None:
    commands = Commands()
    loop = asyncio.get_running_loop()
    print("Rove commands (Ctrl-D to quit). Try !help")
    try:
        while True:
            text = await loop.run_in_executor(None, input, "> ")
            if text.strip():
                print(await commands.handle(text.strip()))
    except EOFError:
        pass
    finally:
        await commands.rove.close()


if __name__ == "__main__":
    asyncio.run(repl())
