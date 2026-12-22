// In Servo 0.9.0 `element.animate()` returns an object without any playback method, so pages that
// call `pause()` or `cancel()` on it throw. GitHub's home page then rebuilt itself every two seconds.
// This adds the playback clock: state, current time, promises and events.
// shortcut: nothing moves on screen, as before. Remove this file once Servo plays script animations.
(() => {
    const proto = window.Animation?.prototype;
    if (!proto || "play" in proto) return;
    const clocks = new WeakMap();
    // `held` is the fixed time of a paused or finished animation, `start` belongs to a running one.
    const clockOf = (animation) => {
        let clock = clocks.get(animation);
        if (!clock) clocks.set(animation, (clock = { held: null, start: 0, rate: 1, state: "idle", timer: 0 }));
        return clock;
    };
    const endOf = (animation) => {
        // Servo leaves `endTime` empty, and `0 * Infinity` is not a number.
        const timing = animation.effect?.getComputedTiming();
        return timing ? Math.max(0, timing.delay + (timing.duration * timing.iterations || 0) + timing.endDelay) : 0;
    };
    const timeOf = (clock) =>
        clock.state === "running" ? (performance.now() - clock.start) * clock.rate : clock.held;
    const newFinished = (clock) => {
        clock.finished = new Promise((resolve, reject) => Object.assign(clock, { resolve, reject }));
        clock.finished.catch(() => {});
        clock.settled = false;
    };
    const fire = (animation, type) => queueMicrotask(() => animation.dispatchEvent(new Event(type)));
    const complete = (animation, clock) => {
        clearTimeout(clock.timer);
        clock.held = clock.rate < 0 ? 0 : endOf(animation);
        clock.state = "finished";
        if (!clock.finished) newFinished(clock);
        clock.settled = true;
        clock.resolve(animation);
        fire(animation, "finish");
    };
    const run = (animation, clock, time) => {
        clearTimeout(clock.timer);
        clock.state = "running";
        clock.start = performance.now() - time / clock.rate;
        if (clock.settled) newFinished(clock);
        const left = (clock.rate < 0 ? time : endOf(animation) - time) / Math.abs(clock.rate);
        // A timer longer than 2^31 ms would fire at once; such an animation never ends in practice.
        if (left < 2 ** 31) clock.timer = setTimeout(complete, Math.max(0, left), animation, clock);
    };
    const hold = (clock, time, state) => {
        clearTimeout(clock.timer);
        clock.held = time;
        clock.state = state;
    };
    const methods = {
        play() {
            const clock = clockOf(this);
            const time = timeOf(clock);
            const end = endOf(this);
            if (clock.rate < 0) run(this, clock, time === null || time <= 0 ? end : time);
            else run(this, clock, time === null || time >= end ? 0 : time);
        },
        pause() {
            const clock = clockOf(this);
            hold(clock, timeOf(clock) ?? 0, "paused");
        },
        finish() {
            const clock = clockOf(this);
            if (clock.state === "finished") return;
            if (!clock.rate || (clock.rate > 0 && endOf(this) === Infinity))
                throw new DOMException("The animation has no end", "InvalidStateError");
            complete(this, clock);
        },
        cancel() {
            const clock = clockOf(this);
            if (clock.state === "idle") return;
            hold(clock, null, "idle");
            if (clock.finished && !clock.settled) clock.reject(new DOMException("The animation was canceled", "AbortError"));
            if (clock.finished) newFinished(clock);
            fire(this, "cancel");
        },
        reverse() {
            const clock = clockOf(this);
            this.playbackRate = -clock.rate;
            this.play();
        },
        updatePlaybackRate(rate) {
            this.playbackRate = rate;
        },
        persist() {},
        commitStyles() {},
    };
    for (const [name, value] of Object.entries(methods))
        Object.defineProperty(proto, name, { value, writable: true, enumerable: true, configurable: true });
    const accessor = (name, get, set) =>
        Object.defineProperty(proto, name, { get, set, enumerable: true, configurable: true });
    accessor("id", function () { return clockOf(this).id ?? ""; }, function (id) { clockOf(this).id = String(id); });
    accessor("pending", () => false);
    accessor("replaceState", () => "active");
    accessor("playState", function () { return clockOf(this).state; });
    accessor("ready", function () { return Promise.resolve(this); });
    accessor("finished", function () {
        const clock = clockOf(this);
        if (!clock.finished) newFinished(clock);
        return clock.finished;
    });
    accessor("currentTime", function () { return timeOf(clockOf(this)); }, function (time) {
        const clock = clockOf(this);
        if (time === null) return;
        time = Number(time);
        if (clock.state === "running" || clock.state === "finished") run(this, clock, time);
        else hold(clock, time, "paused");
    });
    accessor("startTime", function () {
        const clock = clockOf(this);
        return clock.state === "running" ? clock.start : null;
    });
    accessor("playbackRate", function () { return clockOf(this).rate; }, function (rate) {
        const clock = clockOf(this);
        const time = timeOf(clock);
        clock.rate = Number(rate);
        if (clock.state !== "running") return;
        if (clock.rate) run(this, clock, time);
        else hold(clock, time, "paused");
    });
    for (const type of ["finish", "cancel", "remove"]) {
        const handlers = new WeakMap();
        accessor(`on${type}`, function () { return handlers.get(this) ?? null; }, function (handler) {
            if (!handlers.has(this)) this.addEventListener(type, (event) => handlers.get(this)?.call(this, event));
            handlers.set(this, typeof handler === "function" ? handler : null);
        });
    }
    const animate = Element.prototype.animate;
    Element.prototype.animate = function (keyframes, options) {
        const animation = animate.call(this, keyframes, options);
        // Servo ignores the timing in `options`.
        const { id = "", duration = "auto", iterations = 1, delay = 0, endDelay = 0 } =
            typeof options === "number" ? { duration: options } : options ?? {};
        animation.effect.updateTiming({ duration, iterations, delay, endDelay });
        animation.id = id;
        animation.play();
        return animation;
    };
})();
