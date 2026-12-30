import asyncio

from jinja2 import DictLoader, Environment, FileSystemLoader


async def read_template(loader: FileSystemLoader, env: Environment, name: str):
    return loader.get_source(env, name)


async def read_template_offloaded(loader: FileSystemLoader, env: Environment, name: str):
    return await asyncio.to_thread(loader.get_source, env, name)


async def read_in_memory(env: Environment, name: str, source: str):
    return DictLoader({name: source}).get_source(env, name)
