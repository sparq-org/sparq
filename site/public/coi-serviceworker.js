/*! coi-serviceworker v0.1.7 - Guido Zuidhof and contributors, licensed under MIT */
// [OPUS-4.8] Vendored from https://github.com/gzuidhof/coi-serviceworker (MIT).
//
// WHY: GitHub Pages cannot set the COOP/COEP response headers that browsers require
// before they expose `SharedArrayBuffer` / set `window.crossOriginIsolated = true`.
// Without cross-origin isolation, `@aztec/bb.js` cannot spin worker threads, so the
// in-tab UltraHonk prover runs single-threaded (see src/lib/zk-prover.ts:maxThreads).
//
// This self-registering service worker re-serves the same-origin responses of the pages in
// its scopes with the isolation headers synthesised, so `crossOriginIsolated` becomes true
// there and bb.js can multithread.
//
// ONLY THE PROVER PAGE LOADS IT, and `data-scopes` on its <script> tag limits the worker to
// that page and to the scripts of its threads (src/lib/prover-page.ts). A page that is not
// isolated yet has to load a second time to become so, and every request of a controlled page
// passes through this worker, so no other page should pay for it.
//
// We use COEP `credentialless` (not `require-corp`) so cross-origin subresources that
// lack a CORP/CORS header still load. This changes NOTHING about what the ZK proof proves or
// its zero-knowledge property — it only unlocks the worker threads bb.js already supports.

let coepCredentialless = false;
if (typeof window === 'undefined') {
    self.addEventListener("install", () => self.skipWaiting());
    self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));

    self.addEventListener("message", (ev) => {
        if (!ev.data) {
            return;
        } else if (ev.data.type === "deregister") {
            self.registration
                .unregister()
                .then(() => {
                    return self.clients.matchAll();
                })
                .then((clients) => {
                    clients.forEach((client) => client.navigate(client.url));
                });
        } else if (ev.data.type === "coepCredentialless") {
            coepCredentialless = ev.data.value;
        }
    });

    self.addEventListener("fetch", function (event) {
        const r = event.request;
        if (r.cache === "only-if-cached" && r.mode !== "same-origin") {
            return;
        }

        const request = (coepCredentialless && r.mode === "no-cors")
            ? new Request(r, {
                credentials: "omit",
            })
            : r;
        event.respondWith(
            fetch(request)
                .then((response) => {
                    if (response.status === 0) {
                        return response;
                    }

                    const newHeaders = new Headers(response.headers);
                    newHeaders.set("Cross-Origin-Embedder-Policy",
                        coepCredentialless ? "credentialless" : "require-corp"
                    );
                    if (!coepCredentialless) {
                        newHeaders.set("Cross-Origin-Resource-Policy", "cross-origin");
                    }
                    newHeaders.set("Cross-Origin-Opener-Policy", "same-origin");

                    return new Response(response.body, {
                        status: response.status,
                        statusText: response.statusText,
                        headers: newHeaders,
                    });
                })
                .catch((e) => console.error(e))
        );
    });

} else {
    (() => {
        const reloadedBySelf = window.sessionStorage.getItem("coiReloadedBySelf");
        window.sessionStorage.removeItem("coiReloadedBySelf");
        const coepDegrading = (reloadedBySelf == "coepdegrade");

        // You can customize the behavior of this script through a global `coi` variable.
        const coi = {
            shouldRegister: () => !reloadedBySelf,
            shouldDeregister: () => false,
            coepCredentialless: () => true,
            coepDegrade: () => true,
            doReload: () => window.location.reload(),
            quiet: false,
            ...window.coi
        };

        const n = navigator;
        const controlling = n.serviceWorker && n.serviceWorker.controller;

        // Record the failure if the page is served by serviceWorker.
        if (controlling && !window.crossOriginIsolated) {
            window.sessionStorage.setItem("coiCoepHasFailed", "true");
        }
        const coepHasFailed = window.sessionStorage.getItem("coiCoepHasFailed");

        if (controlling) {
            // Reload only on the first failure.
            const reloadToDegrade = coi.coepDegrade() && !(
                coepDegrading || window.crossOriginIsolated
            );
            n.serviceWorker.controller.postMessage({
                type: "coepCredentialless",
                value: (reloadToDegrade || coepHasFailed && coi.coepDegrade())
                    ? false
                    : coi.coepCredentialless(),
            });
            if (reloadToDegrade) {
                !coi.quiet && console.log("Reloading page to degrade COEP.");
                window.sessionStorage.setItem("coiReloadedBySelf", "coepdegrade");
                coi.doReload("coepdegrade");
            }

            if (coi.shouldDeregister()) {
                n.serviceWorker.controller.postMessage({ type: "deregister" });
            }
        }

        // If we're already coi: do nothing. Perhaps it's due to this script doing its job, or COOP/COEP are
        // already set from the origin server. Also if the browser has no notion of crossOriginIsolated, just give up here.
        if (window.crossOriginIsolated !== false || !coi.shouldRegister()) return;

        if (!window.isSecureContext) {
            !coi.quiet && console.log("COOP/COEP Service Worker not registered, a secure context is required.");
            return;
        }

        // In some environments (e.g. Firefox private mode) this won't be available
        if (!n.serviceWorker) {
            !coi.quiet && console.error("COOP/COEP Service Worker not registered, perhaps due to private mode.");
            return;
        }

        // `document.currentScript` is this script's own <script> tag, async or not.
        const { src: swPath, dataset } = document.currentScript;
        const scopes = dataset.scopes.split(" ");

        // Reload once, and only when the worker is active for all scopes: a document that is
        // fetched earlier is not controlled, so it would not be isolated either. The flag goes up
        // at once, so that it means "a reload is coming" (e2e/support/app-ready.ts reads it).
        const activated = (worker) => new Promise((resolve) => {
            const look = () => {
                if (worker.state === "activated") resolve();
            };
            worker.addEventListener("statechange", look);
            look();
        });
        Promise.all(scopes.map((scope) => n.serviceWorker.register(swPath, { scope }))).then(
            (registrations) => {
                // [FABLE-5] sq-bx1zv — Firefox can FULFIL register() with `registration === undefined`
                // when service-worker registration is disallowed for the context (e.g. the Playwright
                // `serviceWorkers: "block"` setting, some private-browsing / policy configs), where
                // Chromium rejects and takes the (err) branch below. Treat a missing registration as a
                // benign no-op: isolation headers simply are not applied, and the page keeps working
                // single-threaded.
                if (registrations.some((registration) => !registration)) {
                    !coi.quiet && console.log(
                        "COOP/COEP Service Worker registration unavailable in this context; continuing without cross-origin isolation."
                    );
                    return;
                }
                !coi.quiet && console.log("COOP/COEP Service Worker registered", scopes.join(" "));
                window.sessionStorage.setItem("coiReloadedBySelf", "registered");
                return Promise.all(
                    registrations.map((r) => activated(r.installing || r.waiting || r.active)),
                ).then(() => {
                    !coi.quiet && console.log("Reloading page to make use of COOP/COEP Service Worker.");
                    coi.doReload();
                });
            },
            (err) => {
                !coi.quiet && console.error("COOP/COEP Service Worker failed to register:", err);
            }
        );
    })();
}
