// Keep the native menu controls and make the book title a route back to Strato.
const title = document.querySelector("#mdbook-menu-bar .menu-title");
if (title) {
    const home = document.createElement("a");
    home.href = "/strato/";
    home.setAttribute("aria-label", "Strato home");
    home.textContent = title.textContent;
    title.replaceChildren(home);
}

// Retain the familiar command shortcut using mdBook's own search controls.
document.addEventListener("keydown", (event) => {
    if (!(event.metaKey || event.ctrlKey) || event.key.toLowerCase() !== "k") return;
    const input = document.getElementById("mdbook-searchbar");
    const toggle = document.getElementById("mdbook-search-toggle");
    if (!input || !toggle) return;
    event.preventDefault();
    if (!input.getClientRects().length) toggle.click();
    input.focus();
    input.select();
});
