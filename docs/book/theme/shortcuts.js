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
