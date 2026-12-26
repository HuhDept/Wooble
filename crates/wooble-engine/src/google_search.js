(() => {
    if (!/^www\.google\.(com|[a-z]{2}|co\.[a-z]{2}|com\.[a-z]{2})$/.test(location.hostname) || location.pathname !== "/search") return;

    // Servo drops `@container` rules, and the results grid of Google, with the column for its left
    // rail, is made of them. The container `srp` is as wide as the window, so a media query does.
    function rewrite(style) {
        if (style?.localName === "style" && style.textContent.includes("@container srp ")) {
            style.textContent = style.textContent.replaceAll("@container srp ", "@media ");
        }
    }

    // Not before the parser is done: it may still be writing into a style, and replacing the text
    // then would cut a rule in half.
    function start() {
        document.querySelectorAll("style").forEach(rewrite);
        new MutationObserver(records => {
            for (const { target, addedNodes } of records) {
                rewrite(target);
                for (const node of addedNodes) {
                    rewrite(node);
                    node.querySelectorAll?.("style").forEach(rewrite);
                }
            }
        }).observe(document, { childList: true, subtree: true });
    }

    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start, { once: true });
    else start();
})();
