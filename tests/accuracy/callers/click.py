import asyncio

from click import Path
from click.shell_completion import BashComplete


async def bash_source(completion: BashComplete):
    return completion.source()


async def bash_source_offloaded(completion: BashComplete):
    return await asyncio.to_thread(completion.source)


async def validate_path(option: Path, value: str):
    return option.convert(value, None, None)


async def validate_path_offloaded(option: Path, value: str):
    return await asyncio.to_thread(option.convert, value, None, None)
