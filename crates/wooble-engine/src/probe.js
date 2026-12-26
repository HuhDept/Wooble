(() => {
    const rows = [];
    function check(label, read) {
        try { rows.push(label + ": " + read()); }
        catch (error) { rows.push(label + ": " + String(error)); }
    }
    check("Document", () => location.origin + " " + document.readyState + " " + document.visibilityState +
        " lang=" + document.documentElement.lang + " scripts=" + document.scripts.length);
    check("UA", () => navigator.userAgent);
    check("Missing APIs", () => ("fetch Promise customElements MutationObserver IntersectionObserver ResizeObserver " +
        "requestIdleCallback indexedDB caches ReadableStream TextDecoder Worker MediaSource MediaCapabilities " +
        "VideoDecoder WebAssembly WebGLRenderingContext").split(" ").filter(k => !window[k]).join(", ") || "none tested");
    check("Storage", () => "cookiesEnabled=" + navigator.cookieEnabled + " localStorage=" + !!window.localStorage +
        " serviceWorker=" + !!navigator.serviceWorker);
    check("Fonts", () => getComputedStyle(document.body || document.documentElement).fontFamily + " status=" +
        (document.fonts ? document.fonts.status : "API unavailable"));
    check("Media", () => {
        const v = document.createElement("video");
        return ["video/mp4", "video/webm"].map(t => t + "=" + (v.canPlayType(t) || "unsupported")).join(" ");
    });
    check("Playback", () => {
        const video = document.querySelector("video.html5-main-video") || document.querySelector("video");
        return video ? "time=" + video.currentTime + " ready=" + video.readyState +
            " paused=" + video.paused + " error=" + (video.error?.code ?? "none") +
            " duration=" + video.duration + " ended=" + video.ended +
            " width=" + video.videoWidth : "video missing";
    });
    check("Seek", () => window.woobleSeek ?? "not tested");
    check("Video quality", () => {
        const video = document.querySelector("video.html5-main-video") || document.querySelector("video");
        if (!video) return "video missing";
        const quality = typeof video.getVideoPlaybackQuality === "function" ? video.getVideoPlaybackQuality() : null;
        return "size=" + video.videoWidth + "x" + video.videoHeight +
            " decoded=" + (quality?.totalVideoFrames ?? video.webkitDecodedFrameCount ?? "unavailable") +
            " dropped=" + (quality?.droppedVideoFrames ?? video.webkitDroppedFrameCount ?? "unavailable");
    });
    check("MSE codecs", () => {
        if (!window.MediaSource || typeof MediaSource.isTypeSupported !== "function") return "unavailable";
        return ['video/mp4; codecs="avc1.640028"', 'video/mp4; codecs="av01.0.04M.08"',
            'video/webm; codecs="vp9"', 'audio/mp4; codecs="mp4a.40.2"',
            'audio/webm; codecs="opus"'].map(type => type + "=" + MediaSource.isTypeSupported(type)).join(" ");
    });
    if (/(^|\.)youtube\.com$/.test(location.hostname)) {
        check("YouTube title", () => document.title);
        check("YouTube quality", () => {
            const player = document.getElementById("movie_player");
            if (!player) return "player missing";
            return "selected=" + (player.getPlaybackQuality?.() ?? "unavailable") +
                " available=" + (player.getAvailableQualityLevels?.().join(",") ?? "unavailable");
        });
        if (location.pathname === "/results") check("YouTube search cards", () =>
            Array.from(document.querySelectorAll(
                "ytd-search #primary ytd-video-renderer,ytd-search #primary yt-lockup-view-model"
            )).filter(card => {
                const bounds = card.getBoundingClientRect();
                return bounds.width > 0 && bounds.height > 0 &&
                    getComputedStyle(card).visibility === "visible";
            }).length);
        check("YouTube guide icons", () => {
            const icons = Array.from(document.querySelectorAll(
                "ytd-guide-entry-renderer yt-icon.guide-icon svg,ytd-mini-guide-entry-renderer yt-icon.guide-icon svg"
            ));
            return icons.filter(svg => svg.getBoundingClientRect().width > 0).length + "/" + icons.length;
        });
        check("YouTube ShadyCSS", () => "themeRefresh=" + new URLSearchParams(location.search).has("themeRefresh") +
            " initialized=" + !!window.ShadyCSS?.ScopingShim);
        check("YouTube UI", () => "home=" + !!document.querySelector("ytd-browse") +
            " skeleton=" + !!document.querySelector("#home-page-skeleton:not([hidden])") +
            " message=" + !!document.querySelector("ytd-message-renderer,yt-formatted-string#message,yt-page-header-renderer") +
            " search=" + !!document.querySelector("input[name=search_query]") +
            " guideLinks=" + document.querySelectorAll("ytd-guide-renderer a[href],ytd-mini-guide-renderer a[href]").length +
            " links=" + document.querySelectorAll("a[href]").length +
            " textLength=" + (document.body ? document.body.innerText.length : "pending"));
        check("YouTube", () => "ytcfg=" + !!window.ytcfg + " initialData=" + !!window.ytInitialData +
            " appDefined=" + !!(window.customElements && customElements.get("ytd-app")) +
            " cards=" + document.querySelectorAll("ytd-rich-item-renderer,ytd-video-renderer,yt-lockup-view-model").length +
            " video=" + !!document.querySelector("video"));
    }
    check("Resource timing", () => {
        const entries = performance.getEntriesByType("resource");
        for (const r of entries.filter(r => ["script","fetch","xmlhttprequest","css","font"].includes(r.initiatorType)).slice(-60)) {
            let u;
            try { u = new URL(r.name); } catch (_) { continue; }
            if (/^https?:$/.test(u.protocol)) rows.push(r.initiatorType + " " +
                (Number.isFinite(r.duration) && r.duration >= 0 ? Math.round(r.duration) + "ms" : "duration=?") +
                " HTTP=" + (r.responseStatus || "?") + " " + u.origin + u.pathname);
        }
        return entries.length;
    });
    return rows;
})()
