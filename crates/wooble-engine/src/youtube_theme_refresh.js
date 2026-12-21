(() => {
    if (location.hostname !== "www.youtube.com" ||
        new URLSearchParams(location.search).get("themeRefresh") !== "1" ||
        Object.hasOwn(window, "ShadyCSS")) return;

    // Servo can run callbacks from the outgoing YouTube app after the new
    // document sets its ShadyCSS config but before webcomponents-sd loads.
    // These two operations are dormant in the site's disableRuntime mode.
    const noop = () => {};
    let shadyCSS;
    Object.defineProperty(window, "ShadyCSS", {
        configurable: true,
        enumerable: true,
        get() { return shadyCSS; },
        set(value) {
            shadyCSS = value;
            if (value?.disableRuntime === true && Object.keys(value).length === 1) {
                value.prepareTemplate = noop;
                value.styleElement = noop;
            } else if (typeof value?.prepareTemplate === "function") {
                Object.defineProperty(window, "ShadyCSS", { value, writable: true });
            }
        },
    });
})();
