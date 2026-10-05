// Sends the CSRF token with htmx's requests, rendered by `laravel::htmx::config()`.
//
// As Axios does, it's read from the `XSRF-TOKEN` cookie for each request and
// sent in an `X-XSRF-TOKEN` header, only to the page's own origin. Read fresh
// each time, it's never stale, as a token written into the page is once a login
// regenerates it.
document.addEventListener("htmx:configRequest", (event) => {
    if (new URL(event.detail.path, document.baseURI).origin !== location.origin) {
        return;
    }

    const cookie = document.cookie.split("; ").find((cookie) => cookie.startsWith("XSRF-TOKEN="));
    if (cookie) {
        event.detail.headers["X-XSRF-TOKEN"] = decodeURIComponent(cookie.slice("XSRF-TOKEN=".length));
    }
});
