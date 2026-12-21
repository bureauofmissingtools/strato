from pathlib import Path


def save_catalog():
    Path("items.csv").read_text()
    Path("items.csv").stat()
