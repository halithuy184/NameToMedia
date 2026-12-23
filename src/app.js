"use strict";
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

const CATEGORIES = [
  ["images", "Resimler", "Bu isimle serbest lisanslı resim bulunamadı."],
  ["bio", "Biyografi", "Bu isim için biyografi bulunamadı."],
  ["companies", "Şirketler", "Bu isimle bağlantılı şirket bulunamadı."],
  ["news", "Haberler", "Bu isimle ilgili haber bulunamadı."],
  ["links", "Bağlantılar", "Bu isim için resmî bağlantı bulunamadı."],
];

let settings;
let token = 0;          // yalnızca son aramanın sonuçları ekrana yazılır
let parts = {};         // kategori -> { items, note }
let asked = [];         // bu aramada istenen kategoriler
let excluded = new Set();
let searching = false;
let downloading = false;
let lastFolder = null;

/** Güvenli öğe üretici: metinler her zaman metin olarak yazılır. */
function el(tag, props = {}, ...children) {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children.filter((c) => c !== null && c !== ""));
  return node;
}
const dots = (...xs) => xs.filter(Boolean).join(" · ");
const link = (url, text) => el("button", {
  type: "button", className: "link", title: url,
  onclick: () => invoke("open_link", { url }).catch((e) => status(e)),
}, text);

// ---------------------------------------------------------------- Ayarlar

function applySettings() {
  document.documentElement.dataset.theme = settings.theme;
  document.querySelectorAll("[data-cat]").forEach((c) => (c.checked = settings.categories[c.dataset.cat]));
  $("bibliography").checked = settings.bibliography;
  document.querySelector(`[name=theme][value="${settings.theme}"]`).checked = true;
  $("folder").textContent = settings.folder;
  $("limit").value = [25, 50, 100, 200].find((n) => n >= settings.imageLimit);
  $("size").value = settings.originalSize ? "original" : "large";
}

async function change(patch) {
  Object.assign(settings, patch);
  applySettings();
  try { await invoke("save_settings", { settings }); } catch (e) { formError(e); }
}

function formError(message) {
  $("form-error").textContent = message ?? "";
  $("form-error").hidden = !message;
}

// ---------------------------------------------------------------- Arama

async function startSearch(name, person) {
  const mine = ++token;
  searching = true;
  parts = {};
  excluded = new Set();
  lastFolder = null;
  asked = CATEGORIES.map((c) => c[0]).filter((c) => settings.categories[c]);
  document.body.classList.remove("start");
  render();
  try {
    await invoke("search", { name, id: person?.id ?? null, token: mine });
  } catch (e) {
    if (mine === token) asked.forEach((c) => (parts[c] ??= { items: null, note: String(e) }));
  }
  if (mine !== token) return;
  searching = false;
  render();
}

function showPeople(people, name) {
  const box = $("who");
  box.hidden = people.length === 0;
  const choose = (person, button) => {
    if (downloading) return;
    box.querySelectorAll("button").forEach((b) => b.setAttribute("aria-pressed", b === button));
    startSearch(name, person);
  };
  box.replaceChildren(...people.map((p, i) => {
    const b = el("button", { type: "button", className: "quiet" }, p.label || name, el("small", {}, p.description));
    b.setAttribute("aria-pressed", i === 0);
    b.onclick = () => choose(p, b);
    return b;
  }));
  if (people.length > 1) box.prepend(el("span", { className: "muted" }, "Kimi arıyorsun?"));
}

$("search-form").onsubmit = async (e) => {
  e.preventDefault();
  if (downloading) return;
  const name = $("name").value.trim();
  formError();
  if (!name) { formError("Önce bir isim yaz."); return $("name").focus(); }
  if (!Object.values(settings.categories).some(Boolean)) return formError("En az bir bilgi türü işaretle.");
  $("search-btn").disabled = true;
  $("search-btn").textContent = "Aranıyor";
  try {
    const people = await invoke("find_candidates", { name });
    showPeople(people, name);
    startSearch(name, people[0]);
  } catch (err) {
    formError(String(err));
  } finally {
    $("search-btn").disabled = downloading;
    $("search-btn").textContent = "Ara";
  }
};

// ---------------------------------------------------------------- Sonuçlar

const views = {
  images(items) {
    const grid = el("div", { className: "grid" });
    for (const i of items) {
      const box = el("input", { type: "checkbox", checked: !excluded.has(i.id) });
      box.setAttribute("aria-label", i.title);
      box.onchange = () => { box.checked ? excluded.delete(i.id) : excluded.add(i.id); renderBar(); };
      const img = el("img", { src: i.thumb, alt: i.title, loading: "lazy", title: i.title });
      const card = el("label", { className: "pic" }, img, box);
      if (settings.bibliography) card.append(el("span", { className: "meta" }, dots(i.author || "Yapanı bilinmiyor", i.license, i.provider)));
      grid.append(card);
    }
    return grid;
  },
  news: (items) => el("ul", { className: "list" }, ...items.map((n) =>
    el("li", {}, link(n.url, n.title), el("div", { className: "meta" }, dots(n.outlet, n.date))))),
  companies: (items) => el("div", { className: "companies" }, ...items.map((c) =>
    el("div", {}, el("h3", {}, c.name), el("div", {}, c.relation),
      el("div", { className: "meta" }, dots(c.industry, c.founded, c.place) || c.description),
      c.website ? link(c.website, c.website.replace(/^https?:\/\/(www\.)?|\/$/g, "")) : ""))),
  bio(b) {
    const text = el("div", {}, ...b.text.split("\n").filter((p) => p.trim()).map((p) => el("p", {}, p)));
    if (settings.bibliography && b.page) text.append(el("p", { className: "meta" }, "Kaynak: ", link(b.page, "Wikipedia")));
    return el("div", { className: "bio" }, text,
      el("dl", {}, ...b.facts.flatMap((f) => [el("dt", {}, f.label), el("dd", {}, f.value)])));
  },
  links: (items) => el("div", { className: "links" }, ...items.map((l) => link(l.url, l.label))),
};

const isEmpty = (items) => !items || items.length === 0;

function section([key, title, none]) {
  const part = parts[key];
  const head = el("div", { className: "head" }, el("h2", {}, title));
  const box = el("section", {}, head);
  if (!part) {
    box.append(el("p", { className: "muted wait" }, key === "news" ? "Haberler taranıyor, bir dakika sürebilir." : "Aranıyor"));
    return box;
  }
  if (isEmpty(part.items)) {
    box.append(el("p", { className: "muted" }, part.note || none));
    return box;
  }
  if (Array.isArray(part.items)) head.append(el("span", { className: "muted" }, String(part.items.length)));
  if (key === "images") {
    const all = (on) => () => {
      excluded = new Set(on ? [] : part.items.map((i) => i.id));
      box.querySelectorAll(".pic input").forEach((c) => (c.checked = on));
      renderBar();
    };
    head.append(
      el("button", { type: "button", className: "link", onclick: all(true) }, "Tümünü seç"),
      el("button", { type: "button", className: "link", onclick: all(false) }, "Seçimi kaldır"));
  }
  box.append(views[key](part.items));
  if (part.note) box.append(el("p", { className: "note" }, part.note));
  return box;
}

function render() {
  $("results").replaceChildren(...CATEGORIES.filter((c) => asked.includes(c[0])).map((c) => {
    const s = section(c);
    s.id = `s-${c[0]}`;
    return s;
  }));
  renderBar();
}

// ---------------------------------------------------------------- İndirme

const wanted = (key) => settings.categories[key] && !isEmpty(parts[key]?.items);
const chosenImages = () => (wanted("images") ? parts.images.items.filter((i) => !excluded.has(i.id)) : []);

function status(text) { $("bar-status").textContent = String(text); }

function renderBar(message) {
  $("bar").hidden = asked.length === 0;
  const images = chosenImages().length;
  const others = CATEGORIES.filter(([k]) => k !== "images" && wanted(k)).map(([, title]) => title.toLocaleLowerCase("tr"));
  const list = [images ? `${images} resim` : "", ...others].filter(Boolean);
  $("download").disabled = downloading || searching || list.length === 0;
  $("download").hidden = downloading;
  $("cancel").hidden = !downloading;
  $("bar-progress").hidden = !downloading;
  $("open-folder").hidden = downloading || !lastFolder;
  $("search-btn").disabled = downloading;
  if (message) return status(message);
  if (downloading) return;
  if (list.length) status(`${searching ? "Şu ana kadar" : "İndirilecek"}: ${list.join(", ")}`);
  else status(searching ? "Aranıyor" : "İndirilecek bir şey seçili değil.");
}

$("download").onclick = async () => {
  downloading = true;
  lastFolder = null;
  $("bar-progress").removeAttribute("value");
  $("cancel").disabled = false;
  renderBar("İndiriliyor");
  let message;
  try {
    const r = await invoke("download", { images: chosenImages().map((i) => i.id) });
    lastFolder = r.folder;
    message = r.cancelled ? `Durduruldu. O ana kadar ${r.saved} resim kaydedildi.`
      : r.reduced && !r.failed ? `İndirme bitti, ${r.reduced} resim istenen boyda alınamadığı için daha küçük kaydedildi. Yeri: ${r.folder}`
      : r.failed ? `İndirme bitti, ${r.failed} resim alınamadı. Kaydedildiği yer: ${r.folder}`
      : `İndirme bitti. Kaydedildiği yer: ${r.folder}`;
  } catch (e) {
    message = String(e);
  }
  downloading = false;
  renderBar(message);
};
$("cancel").onclick = () => { $("cancel").disabled = true; status("Durduruluyor"); invoke("cancel_download"); };
$("open-folder").onclick = () => invoke("open_folder", { path: lastFolder }).catch(status);

// ---------------------------------------------------------------- Güncelleme

async function checkUpdate(manual) {
  if (manual) { $("check-update").disabled = true; $("update-state").textContent = "Denetleniyor"; }
  try {
    const version = await invoke("check_update");
    if (version) {
      $("update-text").textContent = `Yeni sürüm hazır: ${version}`;
      $("update-bar").hidden = false;
    }
    $("update-state").textContent = version ? `Yeni sürüm hazır: ${version}` : "Program güncel.";
  } catch (e) {
    // Açılışta sessiz kalır; internet yokken program yine kullanılabilir.
    if (manual) $("update-state").textContent = String(e);
  } finally {
    $("check-update").disabled = false;
  }
}
$("check-update").onclick = () => checkUpdate(true);
$("update-now").onclick = async () => {
  $("update-now").disabled = true;
  try { await invoke("install_update"); }
  catch (e) { $("update-text").textContent = String(e); }
  $("update-now").disabled = false;
};

// ---------------------------------------------------------------- Başlangıç

$("open-settings").onclick = () => $("settings").showModal();
$("limit").onchange = () => change({ imageLimit: Number($("limit").value) });
$("size").onchange = () => change({ originalSize: $("size").value === "original" });
$("pick").onclick = async () => { const folder = await invoke("pick_folder"); if (folder) change({ folder }); };
document.querySelectorAll("[name=theme]").forEach((r) => (r.onchange = () => change({ theme: r.value })));
document.querySelectorAll("[data-cat]").forEach((c) => (c.onchange = () => {
  change({ categories: { ...settings.categories, [c.dataset.cat]: c.checked } });
  if (!downloading) renderBar();
}));
$("bibliography").onchange = () => {
  change({ bibliography: $("bibliography").checked });
  if (asked.length && !downloading) render();
};

(async () => {
  document.body.classList.add("start");
  settings = await invoke("get_settings");
  applySettings();
  await listen("search-part", ({ payload }) => {
    if (payload.search !== token) return;
    parts[payload.category] = payload;
    const spec = CATEGORIES.find((c) => c[0] === payload.category);
    const fresh = section(spec);
    fresh.id = `s-${payload.category}`;
    $(fresh.id)?.replaceWith(fresh);
    renderBar();
  });
  await listen("download-progress", ({ payload: [done, total] }) => {
    if (!downloading) return;
    $("bar-progress").max = total;
    $("bar-progress").value = done;
    if (!$("cancel").disabled) status(`İndiriliyor: ${done} / ${total} resim`);
  });
  $("version").textContent = await window.__TAURI__.app.getVersion();
  checkUpdate(false);
})();
