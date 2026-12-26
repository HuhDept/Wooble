// YouTube serves video ads from the same hosts as the video, so request rules cannot stop them:
// jump to the end of the ad and press "Skip" when it is there.
(() => {
    if (window !== window.top || !/(^|\.)youtube\.com$/.test(location.hostname)) return;
    setInterval(() => {
        if (document.hidden) return;
        const player = document.querySelector(".html5-video-player.ad-showing");
        if (!player) return;
        const video = player.querySelector("video");
        if (video && Number.isFinite(video.duration) && video.currentTime < video.duration - 0.1) {
            video.currentTime = video.duration;
        }
        player.querySelector(".ytp-skip-ad-button, .ytp-ad-skip-button, .ytp-ad-skip-button-modern")?.click();
    }, 500);
})();
