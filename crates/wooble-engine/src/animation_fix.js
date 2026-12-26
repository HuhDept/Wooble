// In Servo 0.9.0 `element.animate()` returns an object without any playback method, so pages that
// call `pause()` or `cancel()` on it throw. GitHub's home page then rebuilt itself every two seconds.
// This adds the playback clock: state, current time, promises and events.
// shortcut: nothing moves on screen, as before. Remove this file once Servo plays script animations.
(() => {
    const proto = window.Animation?.prototype;
    if (!proto || "play" in proto) return;

    const WeakMapCtor = WeakMap;
    const WeakRefCtor = typeof WeakRef === "function" ? WeakRef : null;
    const PromiseCtor = Promise;
    const EventCtor = Event;
    const DOMExceptionCtor = DOMException;
    const defineProperty = Object.defineProperty;
    const objectEntries = Object.entries;
    const objectAssign = Object.assign;
    const toNumber = Number;
    const toStringValue = String;
    const isFiniteNumber = Number.isFinite;
    const mathMax = Math.max;
    const mathAbs = Math.abs;
    const setTimer = window.setTimeout.bind(window);
    const clearTimer = window.clearTimeout.bind(window);
    const scheduleMicrotask = queueMicrotask.bind(window);
    const perfNow = performance.now.bind(performance);
    const promiseResolve = PromiseCtor.resolve.bind(PromiseCtor);

    const clocks = new WeakMapCtor();
    // `held` is the fixed time of a paused or finished animation, `start` belongs to a running one.
    const clockOf = (animation) => {
        let clock = clocks.get(animation);
        if (!clock) clocks.set(animation, (clock = { held: null, start: 0, rate: 1, state: "idle", timer: 0 }));
        return clock;
    };
    const endOf = (animation) => {
        // Servo leaves `endTime` empty, and `0 * Infinity` is not a number.
        const timing = animation.effect?.getComputedTiming();
        if (!timing) return 0;
        const active = timing.duration * timing.iterations || 0;
        const end = timing.delay + active + timing.endDelay;
        return Number.isNaN(end) ? 0 : mathMax(0, end);
    };
    const timeOf = (clock) =>
        clock.state === "running" ? (perfNow() - clock.start) * clock.rate : clock.held;
    const newFinished = (clock) => {
        clock.finished = new PromiseCtor((resolve, reject) => objectAssign(clock, { resolve, reject }));
        clock.finished.catch(() => {});
        clock.settled = false;
    };
    const fire = (animation, type) => scheduleMicrotask(() => animation.dispatchEvent(new EventCtor(type)));
    const hold = (clock, time, state) => {
        clearTimer(clock.timer);
        clock.timer = 0;
        clock.held = time;
        clock.state = state;
    };
    const complete = (animation, clock) => {
        clearTimer(clock.timer);
        clock.timer = 0;
        clock.held = clock.rate < 0 ? 0 : endOf(animation);
        clock.state = "finished";
        if (!clock.finished) newFinished(clock);
        clock.settled = true;
        clock.resolve(animation);
        fire(animation, "finish");
    };
    const run = (animation, clock, time) => {
        clearTimer(clock.timer);
        clock.timer = 0;
        if (!isFiniteNumber(time)) {
            hold(clock, 0, "paused");
            return;
        }
        if (!isFiniteNumber(clock.rate) || clock.rate === 0) {
            hold(clock, time, "paused");
            return;
        }
        clock.state = "running";
        clock.start = perfNow() - time / clock.rate;
        if (clock.settled) newFinished(clock);
        const end = endOf(animation);
        const left = (clock.rate < 0 ? time : end - time) / mathAbs(clock.rate);
        // A timer longer than 2^31 ms would fire at once; such an animation never ends in practice.
        if (isFiniteNumber(left) && left < 2 ** 31) {
            const animRef = WeakRefCtor ? new WeakRefCtor(animation) : null;
            const strongAnim = WeakRefCtor ? null : animation;
            clock.timer = setTimer(() => {
                clock.timer = 0;
                const anim = animRef ? animRef.deref() : strongAnim;
                if (!anim) return;
                const target = anim.effect?.target;
                if (target && target.isConnected === false) {
                    hold(clock, null, "idle");
                    return;
                }
                complete(anim, clock);
            }, mathMax(0, left));
        }
    };
    const methods = {
        play() {
            const clock = clockOf(this);
            const time = timeOf(clock);
            const end = endOf(this);
            if (clock.rate === 0) {
                hold(clock, time ?? 0, "paused");
            } else if (clock.rate < 0) {
                run(this, clock, time === null || time <= 0 ? (isFiniteNumber(end) ? end : 0) : time);
            } else {
                run(this, clock, time === null || time >= end ? 0 : time);
            }
        },
        pause() {
            const clock = clockOf(this);
            const current = timeOf(clock);
            hold(clock, isFiniteNumber(current) ? current : 0, "paused");
        },
        finish() {
            const clock = clockOf(this);
            if (clock.state === "finished") return;
            if (!clock.rate || (clock.rate > 0 && endOf(this) === Infinity))
                throw new DOMExceptionCtor("The animation has no end", "InvalidStateError");
            complete(this, clock);
        },
        cancel() {
            const clock = clockOf(this);
            if (clock.state === "idle") return;
            hold(clock, null, "idle");
            if (clock.finished && !clock.settled) clock.reject(new DOMExceptionCtor("The animation was canceled", "AbortError"));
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
    for (const [name, value] of objectEntries(methods))
        defineProperty(proto, name, { value, writable: true, enumerable: true, configurable: true });
    const accessor = (name, get, set) =>
        defineProperty(proto, name, { get, set, enumerable: true, configurable: true });
    accessor("id", function () { return clockOf(this).id ?? ""; }, function (id) { clockOf(this).id = toStringValue(id); });
    accessor("pending", () => false);
    accessor("replaceState", () => "active");
    accessor("playState", function () { return clockOf(this).state; });
    accessor("ready", function () { return promiseResolve(this); });
    accessor("finished", function () {
        const clock = clockOf(this);
        if (!clock.finished) newFinished(clock);
        return clock.finished;
    });
    accessor("currentTime", function () { return timeOf(clockOf(this)); }, function (time) {
        const clock = clockOf(this);
        if (time === null) return;
        time = toNumber(time);
        if (!isFiniteNumber(time)) return;
        if (clock.state === "running" || clock.state === "finished") run(this, clock, time);
        else hold(clock, time, "paused");
    });
    accessor("startTime", function () {
        const clock = clockOf(this);
        return clock.state === "running" ? clock.start : null;
    });
    accessor("playbackRate", function () { return clockOf(this).rate; }, function (rate) {
        const clock = clockOf(this);
        const numeric = toNumber(rate);
        if (!isFiniteNumber(numeric)) return;
        const time = timeOf(clock);
        clock.rate = numeric;
        if (clock.state !== "running") return;
        if (clock.rate) run(this, clock, isFiniteNumber(time) ? time : 0);
        else hold(clock, isFiniteNumber(time) ? time : 0, "paused");
    });
    for (const type of ["finish", "cancel", "remove"]) {
        const handlers = new WeakMapCtor();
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
