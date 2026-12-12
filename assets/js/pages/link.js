import '../grid/index.js';
import '../sharing/link-upload.js';
import { register } from '../core/registry.js';

// On Android, "Open in the app" hands the link to the app through an intent URL, which works with
// any server address and any build of the app; without the app, the browser stays on this page.
register('open-in-app', (link) => {
    if (!/Android/i.test(navigator.userAgent)) return;
    const page = `${location.origin}${location.pathname}`;
    link.href = `intent://${location.host}${location.pathname}#Intent;scheme=familyphotos;`
        + `S.browser_fallback_url=${encodeURIComponent(page)};end`;
    link.hidden = false;
});
