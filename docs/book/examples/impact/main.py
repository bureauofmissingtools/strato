from pathlib import Path


def load_fragment(name: str) -> str:
    return Path(name).read_text(encoding="utf-8")


def article() -> str:
    return load_fragment("article.html")


def sidebar() -> str:
    return load_fragment("sidebar.html")


def render_page() -> str:
    return article() + sidebar()


def read_counter() -> str:
    return Path("views.txt").read_text(encoding="utf-8")


async def preview() -> str:
    return render_page()


async def dashboard() -> str:
    return render_page() + read_counter()
