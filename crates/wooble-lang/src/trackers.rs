//! Built-in lightweight ad/tracker/analytics domain matcher for `host.is_tracker()`.

/// Known ad, tracker, telemetry, and analytics domains (matched exactly or as any subdomain).
/// Stored as a zero-heap static slice for O(1) startup and sub-microsecond matching.
const TRACKER_DOMAINS: &[&str] = &[
    // Google / Alphabet ads & telemetry
    "doubleclick.net",
    "googlesyndication.com",
    "google-analytics.com",
    "googletagmanager.com",
    "googletagservices.com",
    "adservice.google.com",
    "googleadservices.com",
    "pagead2.googlesyndication.com",
    "fundingchoicesmessages.google.com",
    "firebase-settings.crashlytics.com",
    "app-measurement.com",
    // Meta / Facebook / Instagram tracking
    "facebook.net",
    "graph.instagram.com",
    // Yandex / VK / Mail.ru ads & metrics
    "mc.yandex.ru",
    "an.yandex.ru",
    "ads.adfox.ru",
    "adfox.yandex.ru",
    "top-fwz1.mail.ru",
    "ad.mail.ru",
    "r.mail.ru",
    "counter.yadro.ru",
    "tns-counter.ru",
    // Major ad networks, SSPs, DSPs & header bidding
    "taboola.com",
    "outbrain.com",
    "criteo.com",
    "criteo.net",
    "pubmatic.com",
    "adnxs.com",
    "rubiconproject.com",
    "openx.net",
    "quantserve.com",
    "moatads.com",
    "amazon-adsystem.com",
    "2mdn.net",
    "doubleverify.com",
    "adsrvr.org",
    "casalemedia.com",
    "indexww.com",
    "smartadserver.com",
    "bidswitch.net",
    "sharethrough.com",
    "triplelift.com",
    "3lift.com",
    "lijit.com",
    "sovrn.com",
    "spotxchange.com",
    "spotx.tv",
    "teads.tv",
    "media.net",
    "revcontent.com",
    "mgid.com",
    "adroll.com",
    "adform.net",
    "adcolony.com",
    "applovin.com",
    "unityads.unity3d.com",
    "vungle.com",
    "inmobi.com",
    "tapjoy.com",
    "chartboost.com",
    "flurry.com",
    "yieldmo.com",
    "gumgum.com",
    "undertone.com",
    "sonobi.com",
    "rhythmone.com",
    "kargo.com",
    "contextweb.com",
    "turn.com",
    "mathtag.com",
    "mediamath.com",
    "eyeota.net",
    "rfihub.com",
    "simpli.fi",
    "stickyadstv.com",
    "freewheel.tv",
    "fwmrm.net",
    "innovid.com",
    "flashtalking.com",
    "serving-sys.com",
    "sizmek.com",
    "zemanta.com",
    "propellerads.com",
    "popads.net",
    "popcash.net",
    "exoclick.com",
    "juicyads.com",
    "trafficjunky.net",
    // Social ad pixels & attribution
    "ads-twitter.com",
    "analytics.twitter.com",
    "ads.linkedin.com",
    "px.ads.linkedin.com",
    "snap.licdn.com",
    "bat.bing.com",
    "clarity.ms",
    "analytics.tiktok.com",
    "ads.tiktok.com",
    "ct.pinterest.com",
    "ads.pinterest.com",
    "tr.snapchat.com",
    "sc-static.net",
    "ads.reddit.com",
    "alb.reddit.com",
    "events.redditmedia.com",
    // Analytics, session replay, A/B testing & error/telemetry collectors
    "hotjar.com",
    "hotjar.io",
    "mixpanel.com",
    "segment.io",
    "segment.com",
    "amplitude.com",
    "scorecardresearch.com",
    "demdex.net",
    "krxd.net",
    "bluekai.com",
    "chartbeat.com",
    "chartbeat.net",
    "omtrdc.net",
    "2o7.net",
    "adobedtm.com",
    "everesttech.net",
    "newrelic.com",
    "nr-data.net",
    "bam.nr-data.net",
    "fullstory.com",
    "logrocket.io",
    "logrocket.com",
    "mouseflow.com",
    "crazyegg.com",
    "luckyorange.com",
    "inspectlet.com",
    "heap.io",
    "heapanalytics.com",
    "pendo.io",
    "optimizely.com",
    "kissmetrics.com",
    "parsely.com",
    "comscore.com",
    "imrworldwide.com",
    "quantcount.com",
    "branch.io",
    "app.link",
    "appsflyer.com",
    "adjust.com",
    "kochava.com",
    "singular.net",
    "braze.com",
    "onesignal.com",
    "pushwoosh.com",
    "hubspot.com",
    "hs-analytics.net",
    "hs-banner.com",
    "hsadspixel.net",
    "marketo.net",
    "mktoresp.com",
    "pardot.com",
    "bing.com/action",
    "sentry-cdn.com",
    "browser-intake-datadoghq.com",
    "bugsnag.com",
    "rollbar.com",
    "posthog.com",
    "plausible.io",
    "matomo.cloud",
    "stats.wp.com",
    "pixel.wp.com",
    "cedexis.com",
    "conviva.com",
    "iasds01.com",
    "adsafeprotected.com",
    "impressions.co",
    "liadm.com",
    "id5-sync.com",
    "crwdcntrl.net",
    "rlcdn.com",
    "tapad.com",
    "exelator.com",
    "blueconic.net",
    "tiqcdn.com",
    "tealiumiq.com",
    "ensighten.com",
    "bounceexchange.com",
    "privy.com",
    "klaviyo.com",
];

/// Host prefixes commonly dedicated to ads, trackers, telemetry, or analytics.
const TRACKER_PREFIXES: &[&str] = &[
    "ads.",
    "ad.",
    "adserver.",
    "adservice.",
    "adsystem.",
    "adclick.",
    "tracker.",
    "tracking.",
    "telemetry.",
    "analytics.",
    "metrics.",
    "pixel.",
    "beacon.",
    "collector.",
    "events.",
    "click.",
];

/// Returns `true` if `host` matches a built-in ad, tracker, or analytics host/prefix.
///
/// Matching is ASCII case-insensitive and allocation-free.
pub fn is_tracker(host: &str) -> bool {
    let host = host.trim().trim_end_matches('.');
    if host.is_empty() {
        return false;
    }

    for &prefix in TRACKER_PREFIXES {
        if starts_with_ignore_ascii_case(host, prefix) {
            return true;
        }
    }

    for &domain in TRACKER_DOMAINS {
        if matches_domain(host, domain) {
            return true;
        }
    }

    false
}

#[inline]
fn starts_with_ignore_ascii_case(host: &str, prefix: &str) -> bool {
    host.len() >= prefix.len()
        && host.is_char_boundary(prefix.len())
        && host[..prefix.len()].eq_ignore_ascii_case(prefix)
}

#[inline]
fn matches_domain(host: &str, domain: &str) -> bool {
    if host.len() == domain.len() {
        host.eq_ignore_ascii_case(domain)
    } else if host.len() > domain.len() {
        let split = host.len() - domain.len();
        host.is_char_boundary(split)
            && host.as_bytes()[split - 1] == b'.'
            && host[split..].eq_ignore_ascii_case(domain)
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_known_domains_and_subdomains() {
        assert!(is_tracker("doubleclick.net"));
        assert!(is_tracker("stats.g.doubleclick.net"));
        assert!(is_tracker("GOOGLE-ANALYTICS.COM"));
        assert!(is_tracker("pagead2.googlesyndication.com"));
        assert!(is_tracker("connect.facebook.net"));
        assert!(is_tracker("mc.yandex.ru"));
        assert!(is_tracker("an.yandex.ru"));
        assert!(is_tracker("cdn.taboola.com"));
        assert!(is_tracker("widgets.outbrain.com"));
        assert!(is_tracker("static.hotjar.com"));
        assert!(is_tracker("api.mixpanel.com"));
        assert!(is_tracker("api.segment.io"));
        assert!(is_tracker("api2.amplitude.com"));
        assert!(is_tracker("bidder.criteo.com"));
        assert!(is_tracker("hbopenbid.pubmatic.com"));
        assert!(is_tracker("sb.scorecardresearch.com"));
        assert!(is_tracker("adservice.google.com"));
        assert!(is_tracker("www.googletagmanager.com."));
        assert!(is_tracker("rs.fullstory.com"));
        assert!(is_tracker("clarity.ms"));
        assert!(is_tracker("analytics.tiktok.com"));
    }

    #[test]
    fn matches_tracker_prefixes() {
        assert!(is_tracker("ads.example.com"));
        assert!(is_tracker("ad.news.org"));
        assert!(is_tracker("tracker.site.io"));
        assert!(is_tracker("telemetry.app.dev"));
        assert!(is_tracker("analytics.shop.com"));
        assert!(is_tracker("metrics.example.org"));
        assert!(is_tracker("pixel.example.net"));
        assert!(is_tracker("ADS.EXAMPLE.COM"));
    }

    #[test]
    fn rejects_non_trackers_and_partial_suffixes() {
        assert!(!is_tracker(""));
        assert!(!is_tracker("example.com"));
        assert!(!is_tracker("rust-lang.org"));
        assert!(!is_tracker("github.com"));
        assert!(!is_tracker("notdoubleclick.net"));
        assert!(!is_tracker("myads.example.com"));
        assert!(!is_tracker("yandex.ru"));
        assert!(!is_tracker("google.com"));
        assert!(!is_tracker("facebook.com"));
    }
}
