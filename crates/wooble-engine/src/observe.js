(() => {
    const report = console.error.bind(console);
    function locationOf(value) {
        if (!value) return "";
        try {
            const u = new URL(value, document.baseURI);
            return /^https?:$/.test(u.protocol) ? u.origin + u.pathname : u.protocol;
        } catch (_) { return ""; }
    }
    function describeReason(reason) {
        try {
            return String(reason);
        } catch (_) {
            return "[unprintable rejection reason]";
        }
    }
    addEventListener("error", e => {
        if (e.target === window) {
            report("JS " + e.message + " " + locationOf(e.filename) + ":" + e.lineno + ":" + e.colno);
        } else if (e.target) {
            report("Resource failed " + e.target.tagName + " " + locationOf(e.target.src || e.target.href));
        }
    }, true);
    addEventListener("unhandledrejection", e => {
        report("Unhandled rejection: " + describeReason(e.reason));
    });
    addEventListener("securitypolicyviolation", e => {
        report("CSP " + e.violatedDirective + " " + locationOf(e.blockedURI));
    });
})();
