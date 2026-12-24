// Keep mdBook's sidebar, theme picker, keyboard shortcuts and search.
const bar = document.querySelector("#mdbook-menu-bar");
if (bar) {
    const title = bar.querySelector(".menu-title");
    const home = document.createElement("a");
    home.href = "../";
    home.textContent = "Verlet";
    const docs = document.createElement("a");
    docs.href = "index.html";
    docs.textContent = "Docs";
    title.replaceChildren(home, docs);

    const sections = document.querySelectorAll("main > h2[id]");
    if (sections.length >= 4) {
        const jump = document.createElement("select");
        jump.setAttribute("aria-label", "Jump to a section on this page");
        jump.add(new Option("On this page", ""));
        for (const heading of sections) {
            jump.add(new Option(heading.textContent, heading.id));
        }
        jump.addEventListener("change", () => {
            if (!jump.value) return;
            const section = document.getElementById(jump.value);
            location.hash = section.id;
            section.querySelector("a.header")?.focus({preventScroll: true});
            jump.selectedIndex = 0;
        });
        title.after(jump);
    }
}
