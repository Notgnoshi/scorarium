// The checked boxes are the selection, so each swap that adds or removes one recounts them.
{
    const count = (dialog) => {
        const button = dialog.querySelector("[data-match-add]");
        const checked = dialog.querySelectorAll("[data-match]:checked").length;
        button.disabled = checked === 0;
        button.textContent = checked === 0 ? "Add links" : checked === 1 ? "Add 1 link" : `Add ${checked} links`;
    };

    document.addEventListener("change", (event) => {
        if (event.target.matches("[data-match]")) {
            count(event.target.closest("dialog"));
        }
    });

    document.addEventListener("htmx:after:settle", (event) => {
        const dialog = event.target.closest?.("dialog");
        if (dialog?.querySelector("[data-match-add]")) {
            count(dialog);
        }
    });

    document.addEventListener("click", (event) => {
        const add = event.target.closest("[data-match-add]");
        if (!add) {
            return;
        }
        const dialog = add.closest("dialog");
        dialog.close();
        const links = document.getElementById("links");
        for (const match of dialog.querySelectorAll("[data-match]:checked")) {
            links.dispatchEvent(new CustomEvent("list:append", { bubbles: true, detail: { url: match.value } }));
        }
    });
}
