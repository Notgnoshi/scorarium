function attachTypeahead(input) {
    if (input.dataset.typeaheadAttached) {
        return;
    }
    input.dataset.typeaheadAttached = "true";
    const menu = document.getElementById(input.getAttribute("aria-controls"));
    const picked = input.parentElement.querySelector("input[type=hidden]");
    let controller = null;
    let dismissed = false;

    const entries = () => [...menu.querySelectorAll(".dropdown-item")];
    const isOpen = () => menu.classList.contains("show");

    function highlight(entry) {
        menu.querySelector(".dropdown-item.active")?.classList.remove("active");
        if (entry) {
            entry.classList.add("active");
            entry.scrollIntoView({ block: "nearest" });
            input.setAttribute("aria-activedescendant", entry.id);
        } else {
            input.removeAttribute("aria-activedescendant");
        }
    }

    function open() {
        menu.classList.add("show");
        input.setAttribute("aria-expanded", "true");
    }

    function close() {
        highlight(null);
        menu.classList.remove("show");
        input.setAttribute("aria-expanded", "false");
    }

    // An empty box is left to `required`, so an optional picker can still be submitted blank.
    const unpicked = () =>
        Boolean(input.dataset.pickRequired) && !picked.value && input.value.trim() !== "";

    function unflag() {
        if (input.dataset.pickRequired && !unpicked()) {
            input.classList.remove("is-invalid");
        }
    }

    const validate = () => input.setCustomValidity(unpicked() ? input.dataset.pickRequired : "");

    function setPick(id) {
        picked.value = id;
        picked.dispatchEvent(new Event("change", { bubbles: true }));
    }

    function refresh(text) {
        // Aborting the older requests keeps stale suggestions out of the new menu.
        controller?.abort();
        dismissed = false;
        controller = new AbortController();
        const { signal } = controller;
        const sibling = input.dataset.typeaheadWith;
        const value = sibling && input.form?.elements[sibling]?.value;
        let answered = false;

        async function ask(url) {
            const request = new URL(url, location.href);
            request.searchParams.set("q", text);
            if (value) {
                request.searchParams.set(sibling.match(/\[(\w+)\]$/)?.[1] ?? sibling, value);
            }
            let html;
            try {
                const response = await fetch(request, { signal });
                if (!response.ok) {
                    return;
                }
                html = await response.text();
            } catch {
                return;
            }
            if (signal.aborted) {
                return;
            }
            if (!answered) {
                answered = true;
                menu.replaceChildren();
            }
            menu.insertAdjacentHTML("beforeend", html);
            entries().forEach((entry, i) => {
                entry.id = `${input.id}-option-${i}`;
            });
            input.dispatchEvent(new CustomEvent("typeahead:suggest", { bubbles: true }));
            if (entries().length === 0) {
                close();
                return;
            }
            if (!dismissed && document.activeElement === input) {
                open();
            }
            // The fragment lists its best match first, so Enter takes it without arrowing down,
            // unless the field opts out because its free text is usually the intended value.
            // A later response leaves the highlight alone so that it does not move under the user.
            if (
                isOpen() &&
                !menu.querySelector(".dropdown-item.active") &&
                !("noDefaultPick" in input.dataset)
            ) {
                const all = entries();
                highlight(
                    picked?.value
                        ? all.find((entry) => entry.dataset.pick === picked.value)
                        : all[0],
                );
            }
        }

        input.dataset.typeahead.split(" ").forEach(ask);
    }

    input.addEventListener("input", () => {
        if (picked) {
            setPick("");
        }
        const text = input.value.trim();
        if (!text) {
            controller?.abort();
            close();
            return;
        }
        refresh(text);
    });

    input.addEventListener("keydown", (event) => {
        switch (event.key) {
            case "ArrowDown":
            case "ArrowUp": {
                const all = entries();
                if (!isOpen() || all.length === 0) {
                    return;
                }
                event.preventDefault();
                const step = event.key === "ArrowDown" ? 1 : -1;
                const current = all.indexOf(menu.querySelector(".dropdown-item.active"));
                // From no highlight, Down goes to the first entry and Up to the last.
                const next = current === -1 ? (step === 1 ? 0 : all.length - 1) : current + step;
                highlight(all[(next + all.length) % all.length]);
                break;
            }
            case "Enter": {
                const active = isOpen() && menu.querySelector(".dropdown-item.active");
                if (active) {
                    event.preventDefault();
                    active.click();
                }
                break;
            }
            case "Escape":
                // Also stops a search input from clearing itself on Escape.
                event.preventDefault();
                dismissed = true;
                if (isOpen()) {
                    close();
                } else {
                    input.blur();
                }
                break;
            case "Tab": {
                const active = isOpen() && menu.querySelector(".dropdown-item.active");
                if (active && input.dataset.pickRequired) {
                    active.click();
                } else {
                    close();
                }
                break;
            }
        }
    });

    let windowLeft = false;
    let clickedIn = false;

    input.addEventListener("focus", () => {
        if (windowLeft) {
            windowLeft = false;
            return;
        }
        input.select();
        const text = input.value.trim();
        if (text && !("typeaheadQuiet" in input.dataset)) {
            refresh(text);
        }
        delete input.dataset.typeaheadQuiet;
    });

    input.addEventListener("mousedown", () => {
        clickedIn = document.activeElement !== input;
    });

    input.addEventListener("click", () => {
        if (clickedIn) {
            input.select();
        }
    });

    input.addEventListener("blur", () => {
        windowLeft = !document.hasFocus();
        close();
        if (unpicked() && !windowLeft) {
            input.classList.add("is-invalid");
        }
    });

    // Keep focus in the input until the entry's click fires, so blur does not close the menu first.
    menu.addEventListener("pointerdown", (event) => event.preventDefault());

    menu.addEventListener("click", (event) => {
        const suggestion = event.target.closest("[data-value]");
        if (suggestion) {
            input.value = suggestion.dataset.value;
            if (picked) {
                setPick(suggestion.dataset.pick ?? "");
            }
            const fields = [];
            const listEntry = input.closest("[data-list-entry]");
            for (const { name, value } of suggestion.attributes) {
                const field =
                    name.startsWith("data-fill-") &&
                    listEntry?.querySelector(`[name$="[${name.slice(10)}]"]`);
                if (field) {
                    field.value = value;
                    fields.push(field);
                }
            }
            fields.forEach((field) => field.dispatchEvent(new Event("change", { bubbles: true })));
            input.dispatchEvent(new CustomEvent("typeahead:pick", { bubbles: true }));
            // A search still pending for the earlier text would open the menu again over the form.
            controller?.abort();
            close();
        }
    });

    if (picked) {
        setPick(picked.value);
        validate();
        // Added after the first change, which must keep a flag that the server drew.
        picked.addEventListener("change", () => {
            validate();
            unflag();
        });
    }
}

document.querySelectorAll("input[data-typeahead]").forEach(attachTypeahead);
// htmx swaps in fresh markup whose typeaheads need attaching. Settling fires once for each swapped
// piece, including out-of-band ones, which the swap event never reaches.
document.addEventListener("htmx:after:settle", (event) =>
    event.target.querySelectorAll("input[data-typeahead]").forEach(attachTypeahead),
);
// An appended list entry enters the page without htmx.
document.addEventListener("focusin", (event) => {
    if (event.target.matches?.("input[data-typeahead]")) {
        attachTypeahead(event.target);
    }
});
