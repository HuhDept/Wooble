(() => {
    if (location.hostname !== "www.youtube.com" || window !== window.top) return;
    const marker = Symbol.for("wooble.youtube.search");
    if (window[marker]) return;
    window[marker] = true;

    const selector = "ytd-search ytd-two-column-search-results-renderer[hidden]";
    function showResults() {
        if (location.pathname !== "/results") return;
        const results = document.querySelector(selector);
        const search = results?.closest("ytd-search");
        if (search?.data?.contents?.twoColumnSearchResultsRenderer &&
            !search.data.hideContents && results.querySelector("#primary ytd-item-section-renderer")) {
            results.removeAttribute("hidden");
        }
    }

    // Polymer can leave the template's hidden attribute on a populated search
    // renderer. Check the backing data before restoring its visibility.
    new MutationObserver(showResults).observe(document, {
        subtree: true, childList: true, attributes: true, attributeFilter: ["hidden"],
    });
    showResults();
})();
