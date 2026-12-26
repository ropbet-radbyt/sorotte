// Served only on the dedicated player origin. The gateway restricts its
// ancestors to Sorotte. Each selection gets its own port and player.
window.addEventListener("message", function initialize(event) {
    if (event.source !== parent || parent === window || !event.ports[0] ||
        !/^[A-Za-z0-9_-]{11}$/.test(event.data?.id)) return;
    window.removeEventListener("message", initialize);
    const port = event.ports[0];
    const videoId = event.data.id;
    const language = code => typeof code === "string" && /^[a-z]{2,3}$/.test(code) ? code : "";
    const captions = language(event.data.captions);
    let player, timer;
    const fail = code => {
        clearInterval(timer);
        port.postMessage({ type: "error", code });
    };

    function sample() {
        const state = player.getPlayerState();
        const duration = player.getDuration();
        if (!(duration > 0)) return;
        const url = player.getVideoUrl();
        // Recommendations must never replace the room selection.
        if (url && new URL(url).searchParams.get("v") !== videoId) {
            player.pauseVideo();
            return fail("changed");
        }
        port.postMessage({
            type: "sample", state, duration, time: player.getCurrentTime(),
            rate: player.getPlaybackRate(), fraction: player.getVideoLoadedFraction(),
            title: player.getIframe().title,
        });
    }

    function ready() {
        port.onmessage = ({ data: { command, value } }) => {
            switch (command) {
                case "play":
                    // An explicit rewind to zero supersedes a previously blocked cue.
                    if (Number.isFinite(value)) player.loadVideoById({ videoId, startSeconds: value });
                    else player.playVideo();
                    break;
                case "pause": player.pauseVideo(); break;
                case "seek": player.seekTo(value, true); break;
                case "volume": player.setVolume(Math.round(value * 100)); break;
                case "muted": value ? player.mute() : player.unMute(); break;
                case "rate":
                    if (player.getAvailablePlaybackRates().includes(value)) player.setPlaybackRate(value);
                    break;
            }
        };
        timer = setInterval(sample, 100);
        sample();
    }

    window.onYouTubeIframeAPIReady = () => {
        player = new YT.Player("player", {
            width: "100%", height: "100%", videoId,
            playerVars: {
                origin: location.origin, widget_referrer: event.origin,
                // YouTube owns quality and alternate audio selection.
                // Leave its settings menu accessible inside the iframe.
                playsinline: 1, controls: 1, disablekb: 1, fs: 0, rel: 0,
                hl: language(event.data.language) || "en",
                ...(captions && { cc_lang_pref: captions, cc_load_policy: 1 }),
            },
            events: {
                onReady: ready,
                onError: e => fail(e.data),
                onAutoplayBlocked: () => port.postMessage({ type: "blocked" }),
            },
        });
    };
    const api = document.createElement("script");
    api.src = "https://www.youtube.com/iframe_api";
    api.onerror = () => fail("api");
    document.head.append(api);
});
