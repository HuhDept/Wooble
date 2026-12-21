// Servo 0.9.0 rasterizes each inline <svg> as a separate image, which breaks icons two ways:
// - an `xmlns` attribute (from markup or script) is serialized twice, the XML is invalid and nothing draws;
// - page CSS never reaches the image, so CSS-colored icons come out black.
// Optimized: tracks only newly added or color-relevant mutated SVG nodes and ignores
// high-frequency video player progress/control style & class churn on YouTube.
(() => {
    const marker = Symbol.for("wooble.svg.fix");
    if (window[marker]) return;
    window[marker] = true;
    const youtube = location.hostname === "www.youtube.com";
    const SVG_NS = "http://www.w3.org/2000/svg";
    let queued = false;
    let scanAll = true;
    let checkYoutubeGuide = youtube;
    let cachedPlayer = null;
    const dirtySvgs = new Set();

    function getYoutubePlayer() {
        if (!youtube) return null;
        if (cachedPlayer && cachedPlayer.isConnected) return cachedPlayer;
        cachedPlayer = document.getElementById("movie_player");
        return cachedPlayer;
    }

    function isYoutubeGuideNode(node) {
        if (!youtube || !node || node.nodeType !== 1) return false;
        const name = node.localName;
        if (
            name === "ytd-guide-renderer" ||
            name === "ytd-mini-guide-renderer" ||
            name === "ytd-guide-entry-renderer" ||
            name === "ytd-mini-guide-entry-renderer" ||
            name === "tp-yt-app-drawer"
        ) {
            return true;
        }
        return name === "yt-icon" && node.classList && node.classList.contains("guide-icon");
    }

    function fixSvg(svg) {
        if (!svg || !svg.isConnected) return;
        // The parser's `xmlns` is namespaced, a script's is not; Servo duplicates both.
        svg.removeAttributeNS(null, "xmlns");
        svg.removeAttributeNS("http://www.w3.org/2000/xmlns/", "xmlns");
        const style = getComputedStyle(svg);
        const current = svg.getAttribute("fill");
        const name = current === "currentColor" ? "color" : "fill";
        const value = style[name];
        if (!value || value.startsWith("url")) return;
        // Black is what Servo draws anyway.
        if (current === null && value === "rgb(0, 0, 0)") return;
        if (svg.getAttribute(name) !== value) svg.setAttribute(name, value);
    }

    function collectSvgsFromNode(node) {
        if (!node || node.nodeType !== 1) return;
        if (node.localName === "svg") {
            dirtySvgs.add(node);
            return;
        }
        if (node.namespaceURI === SVG_NS) {
            const ancestor = node.closest ? node.closest("svg") : null;
            if (ancestor) dirtySvgs.add(ancestor);
            return;
        }
        if (node.querySelectorAll) {
            for (const svg of node.querySelectorAll("svg")) {
                dirtySvgs.add(svg);
            }
        }
    }

    function paint() {
        queued = false;
        if (youtube && checkYoutubeGuide) {
            checkYoutubeGuide = false;
            // YouTube hides these icons when it has a thumbnail instead. Servo
            // can leave the hidden attribute set even on entries with an icon.
            for (const icon of document.querySelectorAll(
                "ytd-guide-entry-renderer yt-icon.guide-icon[hidden]:not([disable-upgrade])," +
                "ytd-mini-guide-entry-renderer yt-icon.guide-icon[hidden]:not([disable-upgrade])"
            )) {
                const entry = icon.closest("ytd-guide-entry-renderer,ytd-mini-guide-entry-renderer");
                if (entry?.data && !entry.data.thumbnail && icon.querySelector("svg path")) {
                    icon.removeAttribute("hidden");
                }
            }
        }
        if (scanAll) {
            scanAll = false;
            dirtySvgs.clear();
            for (const svg of document.querySelectorAll("svg")) {
                fixSvg(svg);
            }
            return;
        }
        if (dirtySvgs.size === 0) return;
        const batch = Array.from(dirtySvgs);
        dirtySvgs.clear();
        for (const svg of batch) {
            fixSvg(svg);
        }
    }

    function schedule() {
        if (!queued) {
            queued = true;
            setTimeout(paint, 150);
        }
    }

    // "fill" and "color" are left out of the filter so our own writes do not retrigger.
    const attributeFilter = ["class", "style", "dark"];
    if (youtube) attributeFilter.push("hidden", "disable-upgrade");
    new MutationObserver((records) => {
        let relevant = false;
        const player = getYoutubePlayer();
        for (const rec of records) {
            if (rec.type === "childList") {
                for (const node of rec.addedNodes) {
                    if (node.nodeType === 1) {
                        collectSvgsFromNode(node);
                        if (isYoutubeGuideNode(node)) {
                            checkYoutubeGuide = true;
                            relevant = true;
                        }
                        if (dirtySvgs.size > 0) relevant = true;
                    }
                }
            } else if (rec.type === "attributes" && rec.target?.nodeType === 1) {
                const target = rec.target;
                const attr = rec.attributeName;
                if (target === document.documentElement || target === document.body) {
                    if (attr === "dark" || attr === "class") {
                        scanAll = true;
                        relevant = true;
                    }
                    continue;
                }
                if (attr === "style") {
                    // Ignore continuous inline-style animations (progress bars, scrubbers,
                    // transforms) on non-SVG elements so we do not force getComputedStyle().
                    if (target.localName === "svg" || target.namespaceURI === SVG_NS) {
                        collectSvgsFromNode(target);
                        if (dirtySvgs.size > 0) relevant = true;
                    }
                    continue;
                }
                if (youtube && (attr === "hidden" || attr === "disable-upgrade")) {
                    if (isYoutubeGuideNode(target)) {
                        checkYoutubeGuide = true;
                        relevant = true;
                    }
                    continue;
                }
                if (player && (target === player || player.contains(target))) {
                    // YouTube toggles player classes (autohide, buffering, playing) every tick;
                    // newly mounted player SVGs are already fixed via childList above.
                    if (target.localName === "svg" || target.namespaceURI === SVG_NS) {
                        collectSvgsFromNode(target);
                        if (dirtySvgs.size > 0) relevant = true;
                    }
                    continue;
                }
                collectSvgsFromNode(target);
                if (dirtySvgs.size > 0) relevant = true;
            }
        }
        if (relevant) schedule();
    }).observe(document, {
        subtree: true, childList: true, attributes: true, attributeFilter,
    });
    addEventListener("load", () => {
        scanAll = true;
        if (youtube) checkYoutubeGuide = true;
        schedule();
    }, true);
    schedule();
})();
