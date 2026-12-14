window.addEventListener('DOMContentLoaded', function () {
    if (!window.mermaid) {
        return;
    }

    window.mermaid.initialize({
        startOnLoad: true,
        theme: 'default'
    });
});
