// Servo 0.9.0 rasterizes each inline <svg> as a separate image, which breaks icons two ways:
// - an `xmlns` attribute (from markup or script) is serialized twice, the XML is invalid and nothing draws;
// - page CSS never reaches the image, so CSS-colored icons come out black.
// Optimized: tracks only newly added or color-relevant mutated SVG nodes and ignores
// high-frequency video player progress/control style & class churn on YouTube.
(() => {
    const youtube = location.hostname === "www.youtube.com";
    const SVG_NS = "http://www.w3.org/2000/svg";
    const XMLNS_NS = "http://www.w3.org/2000/xmlns/";
    let queued = false;
    let scanAll = true;
    let checkYoutubeGuide = youtube;
    let cachedPlayer = null;
    const dirtySvgs = new Set();
    const dirtyContainers = new Set();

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
        // Only touch the attribute when it is actually present on the element.
        if (svg.hasAttributeNS(null, "xmlns")) {
            svg.removeAttributeNS(null, "xmlns");
        }
        if (svg.hasAttributeNS(XMLNS_NS, "xmlns")) {
            svg.removeAttributeNS(XMLNS_NS, "xmlns");
        }
        const style = getComputedStyle(svg);
        const currentFill = svg.getAttribute("fill");
        const currentStroke = svg.getAttribute("stroke");
        if (currentFill === "currentColor" || currentStroke === "currentColor") {
            const color = style.color;
            if (color && !color.startsWith("url") && svg.getAttribute("color") !== color) {
                svg.setAttribute("color", color);
            }
        }
        if (currentFill !== "currentColor") {
            const fill = style.fill;
            if (
                fill &&
                !fill.startsWith("url") &&
                !(currentFill === null && fill === "rgb(0, 0, 0)") &&
                svg.getAttribute("fill") !== fill
            ) {
                svg.setAttribute("fill", fill);
            }
        }
        if (currentStroke !== "currentColor") {
            const stroke = style.stroke;
            if (
                stroke &&
                stroke !== "none" &&
                !stroke.startsWith("url") &&
                svg.getAttribute("stroke") !== stroke
            ) {
                svg.setAttribute("stroke", stroke);
            }
        }
    }

    function queueNode(node) {
        if (!node || node.nodeType !== 1) return false;
        if (node.localName === "svg") {
            dirtySvgs.add(node);
            return true;
        }
        if (node.namespaceURI === SVG_NS) {
            const ancestor = node.closest ? node.closest("svg") : null;
            if (ancestor) {
                dirtySvgs.add(ancestor);
                return true;
            }
            return false;
        }
        dirtyContainers.add(node);
        return true;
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
            dirtyContainers.clear();
            for (const svg of document.querySelectorAll("svg")) {
                fixSvg(svg);
            }
            return;
        }
        if (dirtyContainers.size > 0) {
            const containers = Array.from(dirtyContainers);
            dirtyContainers.clear();
            for (const container of containers) {
                if (!container.isConnected || !container.querySelectorAll) continue;
                for (const svg of container.querySelectorAll("svg")) {
                    dirtySvgs.add(svg);
                }
            }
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

    // "fill", "stroke", and "color" are left out of the filter so our own writes do not retrigger.
    const attributeFilter = ["class", "style", "dark"];
    if (youtube) attributeFilter.push("hidden", "disable-upgrade");
    new MutationObserver((records) => {
        let relevant = false;
        const player = getYoutubePlayer();
        for (const rec of records) {
            if (rec.type === "childList") {
                for (const node of rec.addedNodes) {
                    if (node.nodeType === 1) {
                        if (queueNode(node)) relevant = true;
                        if (isYoutubeGuideNode(node)) {
                            checkYoutubeGuide = true;
                            relevant = true;
                        }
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
                        if (queueNode(target)) relevant = true;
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
                        if (queueNode(target)) relevant = true;
                    }
                    continue;
                }
                if (!scanAll && queueNode(target)) relevant = true;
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
