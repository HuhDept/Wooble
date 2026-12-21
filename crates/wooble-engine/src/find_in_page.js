(query, step) => {
    const selection = window.getSelection();
    if (!document.body || !selection) {
        return [0, 0];
    }
    if (!query) {
        selection.removeAllRanges();
        return [0, 0];
    }

    const literal = query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const matches = new RegExp(literal, "gi");
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    const ranges = [];
    let current = -1;
    const selected = selection.rangeCount && selection.getRangeAt(0);

    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        const element = node.parentElement;
        if (!element || element.closest("script,style,template,noscript,[hidden]")) {
            continue;
        }
        const style = getComputedStyle(element);
        if (style.visibility === "hidden" || style.visibility === "collapse" || style.display === "none") {
            continue;
        }
        for (const match of node.data.matchAll(matches)) {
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
