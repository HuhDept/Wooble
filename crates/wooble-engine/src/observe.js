(() => {
    const marker = Symbol.for("wooble.diagnostics.observer");
    if (window[marker]) return;
    window[marker] = true;
    const report = console.error.bind(console);
    function locationOf(value) {
        if (!value) return "";
        try {
            const u = new URL(value, document.baseURI);
            return /^https?:$/.test(u.protocol) ? u.origin + u.pathname : u.protocol;
        } catch (_) { return ""; }
    }
    addEventListener("error", e => {
        if (e.target === window) {
            report("JS " + e.message + " " + locationOf(e.filename) + ":" + e.lineno + ":" + e.colno);
        } else if (e.target) {
            report("Resource failed " + e.target.tagName + " " + locationOf(e.target.src || e.target.href));
        }
    }, true);
    addEventListener("unhandledrejection", e => {
        report("Unhandled rejection: " + String(e.reason));
    });
    addEventListener("securitypolicyviolation", e => {
        report("CSP " + e.violatedDirective + " " + locationOf(e.blockedURI));
    });
})();
