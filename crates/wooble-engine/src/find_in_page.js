(query, step) => {
    const MAX_MATCHES = 5000;
    const selection = window.getSelection();
    if (!document.body || !selection) {
        return [0, 0];
    }
    if (!query) {
        selection.removeAllRanges();
        return [0, 0];
    }

    const SKIP_TAGS = new Set(["SCRIPT", "STYLE", "TEMPLATE", "NOSCRIPT"]);
    const renderedCache = new Map();
    const visibleCache = new Map();

    function isAncestorRendered(el) {
        const cached = renderedCache.get(el);
        if (cached !== undefined) return cached;
        if (SKIP_TAGS.has(el.tagName) || el.hasAttribute("hidden")) {
            renderedCache.set(el, false);
            return false;
        }
        const style = getComputedStyle(el);
        if (style.display === "none") {
            renderedCache.set(el, false);
            return false;
        }
        const parent = el.parentElement;
        const ok = !parent || parent === document.documentElement || isAncestorRendered(parent);
        renderedCache.set(el, ok);
        return ok;
    }

    function isElementVisible(el) {
        const cached = visibleCache.get(el);
        if (cached !== undefined) return cached;
        if (!isAncestorRendered(el)) {
            visibleCache.set(el, false);
            return false;
        }
        const style = getComputedStyle(el);
        const visible = style.visibility !== "hidden" && style.visibility !== "collapse";
        visibleCache.set(el, visible);
        return visible;
    }

    const literal = query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const matches = new RegExp(literal, "gi");
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    const ranges = [];
    let current = -1;
    const selected = selection.rangeCount && selection.getRangeAt(0);

    for (let node = walker.nextNode(); node && ranges.length < MAX_MATCHES; node = walker.nextNode()) {
        const element = node.parentElement;
        if (!element || !isElementVisible(element)) {
            continue;
        }
        for (const match of node.data.matchAll(matches)) {
            if (ranges.length >= MAX_MATCHES) break;
            const range = document.createRange();
            range.setStart(node, match.index);
            range.setEnd(node, match.index + match[0].length);
            if (selected && selected.startContainer === node &&
                selected.startOffset === range.startOffset && selected.endOffset === range.endOffset) {
                current = ranges.length;
            }
            ranges.push(range);
        }
    }

    selection.removeAllRanges();
    if (ranges.length === 0) {
        return [0, 0];
    }
    const index = step === 0 || current === -1
        ? (step < 0 ? ranges.length - 1 : 0)
        : (current + step + ranges.length) % ranges.length;
    const range = ranges[index];
    selection.addRange(range);
    range.startContainer.parentElement.scrollIntoView({ block: "center", inline: "nearest" });
    return [index + 1, ranges.length];
}
