(() => {
  const $ = selector => document.querySelector(selector);
  const menu = $("button.menu");
  if (window.self !== window.top) {
    const compareLink = $('footer a[href="../index.html"]');
    if (compareLink) compareLink.hidden = true;
  }
  const isOpen = () => menu.getAttribute("aria-expanded") === "true";
  function showMenu(open) {
    menu.setAttribute("aria-expanded", String(open));
    if (open) $("#links a").focus();
  }
  menu.onclick = () => showMenu(!isOpen());
  document.addEventListener("click", event => {
    if (!menu.contains(event.target)) showMenu(false);
  });
  document.addEventListener("focusin", event => {
    if (!event.target.closest("header")) showMenu(false);
  });
  document.addEventListener("keydown", event => {
    if (event.key === "Escape" && isOpen()) {
      showMenu(false);
      menu.focus();
    }
  });

  function group(attribute, onSelect) {
    const items = document.querySelectorAll("[data-" + attribute + "]");
    for (const item of items) {
      item.addEventListener("click", () => {
        for (const other of items) other.setAttribute("aria-pressed", String(other === item));
        onSelect(item.dataset[attribute], item);
      });
    }
  }

  const captions = {
    "wb-live": "Follow the steps of active runs and find recent completions in one window.",
    "wb-overview": "Compare token volume, cache savings, and estimated costs across models.",
    "wb-projects": "See which repositories account for the most usage, with related worktrees grouped together.",
    "wb-sessions": "Inspect the model, duration, and usage of individual sessions.",
    "wb-budgets": "Set soft spending limits and check the 30-day forecast against your plan.",
    "presence-priority": "Choose which two apps appear on your Discord profile. Sharing is optional."
  };
  group("view", (view, button) => {
    const path = "../../assets/screenshots/" + view + ".png";
    const image = $(".shot img");
    image.src = path;
    image.alt = button.textContent + " in Discodex for Windows";
    for (const link of document.querySelectorAll("figure a")) link.href = path;
    $("figcaption span").textContent = button.textContent + " · " +
      (view === "presence-priority" ? "Tray settings" : "Sample sessions");
    if ($("#about-view")) $("#about-view").textContent = captions[view];
  });
  $("[data-open]").onclick = () => $('[data-view="wb-live"]').click();

  const search = $("#search");
  const providers = document.querySelectorAll("#list li");
  function filter() {
    const type = $('.filters [aria-pressed="true"]').dataset.filter;
    const query = search.value.toLowerCase().trim();
    let matches = 0;
    for (const provider of providers) {
      const name = provider.querySelector("div").firstChild.textContent;
      const available = type === "all" || provider.dataset.kind.split(" ").includes(type);
      provider.hidden = !available || !name.toLowerCase().includes(query);
      if (!provider.hidden) matches++;
    }
    $("#count").textContent = matches + (matches === 1 ? " provider" : " providers");
    $("#list").scrollTop = 0;
    $("#empty").hidden = matches > 0;
  }
  group("filter", filter);
  search.oninput = filter;
  $("#empty button").onclick = () => {
    search.value = "";
    $(".filters button").click();
    search.focus();
  };
  filter();
})();
