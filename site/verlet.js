// Keep mdBook's controls and event handlers. The header spans both the book
// and the article so resizing the chapter list never moves the toolbar.
const bar = document.querySelector("#mdbook-menu-bar");
if (bar) {
    const toggle = document.querySelector("#mdbook-sidebar-toggle-anchor");
    toggle.before(bar);
    const brand = bar.querySelector(".menu-title");
    const home = document.createElement("a");
    home.href = "../";
    home.textContent = "Verlet";
    const docs = document.createElement("a");
    docs.href = "index.html";
    docs.textContent = "Docs";
    brand.replaceChildren(home, docs);
    const chaptersButton = bar.querySelector("#mdbook-sidebar-toggle");
    chaptersButton.tabIndex = 0;
    chaptersButton.setAttribute("role", "button");
    chaptersButton.addEventListener("keydown", event => {
        if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            chaptersButton.click();
        }
    });
    bar.prepend(chaptersButton, brand);

    const search = bar.querySelector("#mdbook-search-toggle");
    bar.querySelector(".left-buttons").prepend(search);
    document.querySelector("#mdbook-searchbar").placeholder = "Search the docs";

    const sidebar = document.querySelector("#mdbook-sidebar");
    sidebar.querySelector("a.active")?.setAttribute("aria-current", "page");
    const chapters = Array.from(sidebar.querySelectorAll(".chapter-item a"));
    for (const link of document.querySelectorAll(".mobile-nav-chapters")) {
        const chapter = chapters.find(item => item.href === link.href);
        if (chapter) {
            link.append(chapter.textContent);
            link.setAttribute("aria-label", link.title + ", " + chapter.textContent);
        }
    }

    // At phone widths the chapter list overlays the article.
    const phone = matchMedia("(max-width: 619px)");
    function dismissSidebar() {
        if (toggle.checked && phone.matches) toggle.click();
    }
    document.querySelector(".page-wrapper").addEventListener("click", event => {
        if (!toggle.checked || !phone.matches) return;
        event.preventDefault();
        event.stopPropagation();
        toggle.click();
    }, true);
    document.querySelector("#mdbook-searchbar").addEventListener("focus", dismissSidebar);
    document.addEventListener("keydown", event => {
        if (event.key === "Escape") dismissSidebar();
    });
}

// mdBook builds this tree at DOMContentLoaded and tracks the current section
// as the reader scrolls. Keep one copy, independent of the chapter list.
document.addEventListener("DOMContentLoaded", () => {
    const sections = document.querySelector("#mdbook-sidebar .on-this-page");
    if (!sections) return;
    if (document.querySelector("#verlet-docs")) {
        sections.remove();
        return;
    }

    const outline = document.createElement("nav");
    outline.className = "outline";
    outline.setAttribute("aria-label", "On this page");
    const label = document.createElement("strong");
    label.textContent = "On this page";
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = label.textContent;
    sections.id = "page-sections";
    button.setAttribute("aria-controls", sections.id);
    button.setAttribute("aria-expanded", "false");
    button.addEventListener("click", () => {
        button.setAttribute("aria-expanded", String(button.getAttribute("aria-expanded") !== "true"));
    });
    sections.addEventListener("click", event => {
        const link = event.target.closest(".header-in-summary");
        if (!link || button.getAttribute("aria-expanded") !== "true") return;
        button.setAttribute("aria-expanded", "false");
        document.getElementById(link.hash.slice(1))?.querySelector(".header")?.focus({preventScroll: true});
    });
    outline.append(label, button, sections);
    document.querySelector("main").before(outline);

    // Long guides can have more sections than fit beside the article.
    let previous;
    function revealSection() {
        const current = sections.querySelector(".current-header");
        if (previous === current) return;
        previous = current;
        if (!current || sections.scrollHeight <= sections.clientHeight) return;
        const item = current.getBoundingClientRect();
        const bounds = sections.getBoundingClientRect();
        if (item.top < bounds.top || item.bottom > bounds.bottom) {
            sections.scrollTop += item.top - bounds.top - bounds.height / 2;
        }
    }
    document.addEventListener("scroll", revealSection, {passive: true});
    revealSection();
});
