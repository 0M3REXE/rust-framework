// How pages answer htmx's error responses, rendered by `laravel::htmx::config()`.
//
// A boosted link or form is a visit, so its error page replaces the page, at
// its URL. Any other request leaves the page where it is, so the error page
// opens over it, in a dialog that Escape or a click outside closes: swapping it
// in would look like a new page without being one, and the back button would
// skip past it. Listeners may cancel the `laravel:error` event to handle an error
// themselves.
document.addEventListener("htmx:beforeSwap", (event) => {
    const detail = event.detail;
    if (!detail.isError) {
        return;
    }

    const error = new CustomEvent("laravel:error", {
        bubbles: true,
        cancelable: true,
        detail: {
            status: detail.xhr.status,
            boosted: detail.boosted,
            response: detail.serverResponse,
            path: detail.pathInfo.requestPath,
            elt: detail.elt,
            xhr: detail.xhr,
        },
    });
    const source = detail.elt.isConnected ? detail.elt : document;
    if (!source.dispatchEvent(error)) {
        return;
    }

    if (detail.boosted) {
        detail.shouldSwap = true;
    } else {
        showErrorDialog(detail.serverResponse);
    }
});

function showErrorDialog(html) {
    if (!document.getElementById("laravel-error-dialog-style")) {
        const style = document.createElement("style");
        style.id = "laravel-error-dialog-style";
        style.textContent = [
            ".laravel-error-dialog{width:calc(100vw - 2rem);height:calc(100dvh - 2rem);max-width:72rem;max-height:none;padding:0;border:0;border-radius:.75rem;overflow:hidden;box-shadow:0 25px 50px -12px rgb(0 0 0/.5)}",
            ".laravel-error-dialog::backdrop{background:rgb(0 0 0/.6)}",
            ".laravel-error-dialog iframe{display:block;width:100%;height:100%;border:0}",
        ].join("");
        document.head.append(style);
    }

    const dialog = document.createElement("dialog");
    dialog.className = "laravel-error-dialog";

    // A frame keeps the error page's styles and the page's apart.
    const frame = document.createElement("iframe");
    frame.title = "Error";
    frame.srcdoc = html;
    dialog.append(frame);

    // The frame fills the dialog, so a click on the dialog itself is a click
    // on its backdrop.
    dialog.addEventListener("click", (event) => {
        if (event.target === dialog) {
            dialog.close();
        }
    });
    dialog.addEventListener("close", () => dialog.remove());

    // Once the frame has focus, keys go to its document, not the dialog's.
    frame.addEventListener("load", () => {
        frame.contentWindow.addEventListener("keydown", (event) => {
            if (event.key === "Escape") {
                dialog.close();
            }
        });
    });

    document.body.append(dialog);
    dialog.showModal();
}
