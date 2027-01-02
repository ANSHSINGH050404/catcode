// Invoked by Runtime.callFunctionOn in the main frame's isolated world.
function browserPage(request) {
    if (!["http:", "https:"].includes(location.protocol) || location.href.length > 8192) {
        return { error: "Expected an HTTP(S) page." };
    }

    function visible(el) {
        const link = el.closest("a[href]");
        if (link && (!["http:", "https:"].includes(link.protocol) ||
            link.username || link.password || link.href.length > 8192)) return false;
        return el.isConnected && el.getClientRects().length > 0 &&
            el.checkVisibility({ visibilityProperty: true, opacityProperty: true }) &&
            !el.matches(":disabled, [aria-disabled=true], input:is([type=file], [type=password])");
    }

    function describe(el) {
        const kind = el.getAttribute("role") || (el.localName === "input" ? el.type : el.localName);
        const name = el.getAttribute("aria-label") || el.labels?.[0]?.innerText ||
            el.innerText || el.placeholder || el.title || el.querySelector("img")?.alt || el.name || el.id || "";
        const label = (kind + " " + name).replace(/\s+/g, " ").trim().slice(0, 120).toWellFormed();
        const href = el.closest("a[href]")?.href;
        return href ? label + " → " + href : label;
    }

    if (request.action === "snapshot") {
        if (document.readyState === "loading" || !document.body) return { loading: true };
        const index = request.page - 1;
        const text = document.body.innerText || "";
        const controls = [];
        const targets = [];
        // Keep the text and controls within the tool output budget. Move a
        // boundary past a low surrogate so emoji stay on one result page.
        const boundary = n => n + Number(/[\uDC00-\uDFFF]/.test(text.charAt(n)));
        const start = boundary(index * 5000);
        const end = boundary((index + 1) * 5000);
        let skip = index * 24;
        let more = text.length > end;
        const selector = "a[href],button,input,textarea,select,summary,[role=button],[role=link],[role=tab],[contenteditable=true]";
        for (const el of document.querySelectorAll(selector)) {
            if (!visible(el) || skip-- > 0) continue;
            if (controls.length === 24) {
                more = true;
                break;
            }
            const label = describe(el);
            controls.push(label);
            targets.push({ el, label });
        }
        globalThis.catSnapshot = { url: location.href, targets };
        return {
            url: location.href,
            title: document.title.slice(0, 512).toWellFormed(),
            text: text.slice(start, end).toWellFormed(),
            controls, more
        };
    }

    // Never re-query by index after review. The page might have replaced a
    // button or navigated while the user was reading the approval prompt.
    const target = globalThis.catSnapshot?.targets[request.element - 1];
    const el = target?.el;
    const link = el?.closest("a[href]");
    if (!el || location.href !== globalThis.catSnapshot.url || !visible(el) || describe(el) !== target.label) {
        return { error: "Page or control changed. Request a new snapshot." };
    }

    if (request.action === "click") {
        if (link?.target === "_blank") location.assign(link.href);
        else el.click();
    } else if (request.action === "fill") {
        if (el.readOnly || !el.matches("input:is([type=text], [type=search], [type=email], [type=tel], [type=url], [type=number], :not([type])), textarea")) {
            return { error: "Choose an editable text field." };
        }
        el.focus();
        el.value = request.text;
        el.dispatchEvent(new Event("input", { bubbles: true }));
        el.dispatchEvent(new Event("change", { bubbles: true }));
    } else if (request.action === "press") {
        el.focus();
        if (document.activeElement !== el) return { error: "Could not focus this control." };
    }
    return { ok: true };
}
