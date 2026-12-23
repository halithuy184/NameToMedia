"use strict";
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

const CATEGORIES = [
  ["images", "Resimler", "Bu isimle resim bulunamadı."],
  ["bio", "Biyografi", "Bu isim için biyografi bulunamadı."],
  ["companies", "Şirketler", "Bu isimle bağlantılı şirket bulunamadı."],
  ["news", "Haberler", "Bu isimle ilgili haber bulunamadı."],
  ["links", "Bağlantılar", "Bu isim için resmî bağlantı bulunamadı."],
];
const GROUPS = [["all", "Tümü"], ["person", "Kendisi"], ["logo", "Logolar"], ["company", "Şirketler ve kurumlar"], ["related", "İlgili"], ["web", "Web"]];

let settings;
let token = 0;          // yalnızca son aramanın sonuçları ekrana yazılır
let parts = {};         // kategori -> { items, note }
let asked = [];         // bu aramada istenen kategoriler
let excluded = new Set();
let searching = false;
let downloading = false;
let lastFolder = null;
let tab = "images";
let group = "all";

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
  document.querySelector("[data-cat=companyImages]").disabled = !settings.categories.images;
  document.querySelector("[data-cat=webImages]").disabled = !settings.categories.images;
  $("limit").disabled = !settings.categories.images;
  $("limit").value = settings.imageLimit;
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
  tab = asked[0];
  group = "all";
  render();
  $("panel").scrollTop = 0;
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
  box.hidden = people.length < 2;
}

$("search-form").onsubmit = async (e) => {
  e.preventDefault();
  if (downloading) return;
  const name = $("name").value.trim();
  formError();
  if (!name) { formError("Önce bir isim yaz."); return $("name").focus(); }
  if (!CATEGORIES.some(([k]) => settings.categories[k])) return formError("En az bir bilgi türü işaretle.");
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

const shown = () => (parts.images?.items ?? []).filter((i) => group === "all" || i.group === group);

/** Numaralı film karesi. Tıklanan kare listeden çizilir. */
function frame(i, number) {
  const box = el("input", { type: "checkbox", checked: !excluded.has(i.id) });
  box.setAttribute("aria-label", `${number}. ${i.about ? `${i.about}, ` : ""}${i.title}`);
  box.onchange = () => { box.checked ? excluded.delete(i.id) : excluded.add(i.id); renderBar(); };
  const caption = settings.bibliography
    ? dots(i.author || "Yapanı bilinmiyor", i.license, i.provider)
    : i.group === "web" ? i.provider : i.about || i.title;
  return el("label", { className: `pic ${i.group}`, title: i.title }, box,
    el("span", { className: "shot" }, el("img", { src: i.thumb, alt: "", loading: "lazy", decoding: "async", referrerPolicy: "no-referrer" })),
    el("span", { className: "cap" }, el("b", {}, String(number)), el("span", {}, caption)));
}

const views = {
  images(items) {
    const number = new Map(items.map((i, n) => [i.id, n + 1]));
    return el("div", { className: `sheet${settings.bibliography ? " cited" : ""}` }, ...shown().map((i) => frame(i, number.get(i.id))));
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

function welcome() {
  const blanks = Array.from({ length: 40 }, (_, n) =>
    el("div", { className: "pic" }, el("span", { className: "shot" }), el("span", { className: "cap" }, el("b", {}, String(n + 1)))));
  blanks.forEach((b) => b.setAttribute("aria-hidden", "true"));
  return el("div", { className: "sheet blank" }, ...blanks, el("div", { className: "hello" },
    el("h2", {}, "Bir isim yaz, kareler dolsun"),
    el("p", {}, "Kişinin fotoğrafları, bağlı olduğu şirketlerin logoları ve binaları burada sıralanır. İstemediğin kareye tıkla, üstü çizilsin.")));
}

function renderTabs() {
  const box = $("tabs");
  box.hidden = asked.length === 0;
  const focused = box.contains(document.activeElement);
  const list = CATEGORIES.filter(([k]) => asked.includes(k));
  box.replaceChildren(...list.map(([key, title], n) => {
    const items = parts[key]?.items;
    const count = !parts[key] || parts[key].partial ? "…" : Array.isArray(items) && items.length ? String(items.length) : "";
    const b = el("button", { type: "button", tabIndex: key === tab ? 0 : -1 }, title, count ? el("small", {}, count) : "");
    b.setAttribute("role", "tab");
    b.setAttribute("aria-selected", key === tab);
    const open = (k) => { tab = k; render(); $("panel").scrollTop = 0; };
    b.onclick = () => open(key);
    b.onkeydown = (e) => {
      const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
      if (step) open(list[(n + step + list.length) % list.length][0]);
    };
    return b;
  }));
  if (focused) box.querySelector("[aria-selected=true]")?.focus();
}

function renderFilters() {
  const items = parts.images?.items;
  const box = $("filters");
  box.hidden = tab !== "images" || isEmpty(items);
  if (box.hidden) return;
  const count = (g) => (g === "all" ? items : items.filter((i) => i.group === g)).length;
  const mark = (on) => () => {
    shown().forEach((i) => (on ? excluded.delete(i.id) : excluded.add(i.id)));
    $("panel").querySelectorAll(".pic input").forEach((c) => (c.checked = on));
    renderBar();
  };
  box.replaceChildren(
    ...GROUPS.filter(([g]) => count(g)).map(([g, title]) => {
      const b = el("button", { type: "button", className: "quiet" }, `${title} ${count(g)}`);
      b.setAttribute("aria-pressed", g === group);
      b.onclick = () => { group = g; render(); $("panel").scrollTop = 0; };
      return b;
    }),
    el("button", { type: "button", className: "link", onclick: mark(true) }, "Hepsini seç"),
    el("button", { type: "button", className: "link", onclick: mark(false) }, "Hepsini çiz"));
}

function renderPanel() {
  const panel = $("panel");
  if (!asked.length) return panel.replaceChildren(welcome());
  const [key, , none] = CATEGORIES.find((c) => c[0] === tab);
  const part = parts[key];
  if (!part) {
    const text = key === "news" ? "Haberler taranıyor, bir dakika sürebilir." : "Aranıyor";
    return panel.replaceChildren(el("p", { className: "note wait" }, text));
  }
  const more = part.partial ? el("p", { className: "note wait" }, "Daha fazla resim aranıyor") : "";
  if (isEmpty(part.items)) return panel.replaceChildren(more || el("p", { className: "note" }, part.note || none));
  const top = panel.scrollTop;
  panel.replaceChildren(...[more, views[key](part.items), part.note ? el("p", { className: "note" }, part.note) : ""].filter(Boolean));
  panel.scrollTop = top;
}

function render() {
  renderTabs();
  renderFilters();
  renderPanel();
  renderBar();
}

// ---------------------------------------------------------------- İndirme

const wanted = (key) => settings.categories[key] && !isEmpty(parts[key]?.items);
const chosenImages = () => (wanted("images") ? parts.images.items.filter((i) => !excluded.has(i.id)) : []);

function status(text) { $("bar-status").textContent = String(text); }

function renderBar(message) {
  const images = chosenImages().length;
  const others = CATEGORIES.filter(([k]) => k !== "images" && wanted(k)).map(([, title]) => title.toLocaleLowerCase("tr"));
  const list = [images ? `${images} resim` : "", ...others].filter(Boolean);
  // Yavaş haber servisi beklenmeden, resimler tamamlanınca indirilebilir.
  const pending = asked.filter((k) => settings.categories[k] && (!parts[k] || parts[k].partial));
  $("download").disabled = downloading || list.length === 0 || (searching && pending.some((k) => k !== "news"));
  $("download").hidden = downloading;
  $("cancel").hidden = !downloading;
  $("bar-progress").hidden = !downloading;
  $("open-folder").hidden = downloading || !lastFolder;
  $("search-btn").disabled = downloading;
  if (message) return status(message);
  if (downloading) return;
  if (!asked.length) return status("Arama yapınca seçtiklerin buradan tek tuşla iner.");
  const waiting = searching && pending.includes("news") ? " Haberler hâlâ taranıyor." : "";
  if (list.length) status(`${searching && $("download").disabled ? "Şu ana kadar" : "İndirilecek"}: ${list.join(", ")}.${waiting}`);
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

let ready = null; // indirilmiş, kurulmayı bekleyen sürüm

function updateState(text) {
  $("update-state").textContent = text;
  $("update-chip").textContent = text;
}

function showUpdate() {
  $("update-title").textContent = `NameToMedia ${ready.version} hazır`;
  const items = ready.notes.split("\n").filter((l) => /^\s*[-*] /.test(l))
    .map((l) => el("li", {}, l.replace(/^\s*[-*] /, "").replace(/\*\*|`/g, "")));
  $("update-notes").replaceChildren(items.length ? el("ul", {}, ...items) : el("p", {}, "Yeni sürüm indirildi ve doğrulandı."));
  $("update-error").hidden = true;
  if ($("settings").open) $("settings").close();
  if (!$("update").open) $("update").showModal();
}

/** Her açılışta kendiliğinden çalışır; bulduğu sürümü indirip kurmayı önerir. */
async function checkUpdate() {
  if (ready) return showUpdate();
  $("check-update").disabled = $("update-chip").disabled = true;
  updateState("Güncelleme denetleniyor");
  try {
    ready = await invoke("check_update");
    updateState(ready ? `Yeni sürüm hazır: ${ready.version}` : "Program güncel");
    $("update-chip").classList.toggle("ready", Boolean(ready));
    if (ready) showUpdate();
  } catch (e) {
    updateState(String(e));
  } finally {
    $("check-update").disabled = $("update-chip").disabled = false;
  }
}
$("check-update").onclick = checkUpdate;
$("update-chip").onclick = checkUpdate;
$("update-now").onclick = async () => {
  $("update-now").disabled = true;
  try {
    await invoke("install_update");
  } catch (e) {
    $("update-error").textContent = String(e);
    $("update-error").hidden = false;
  }
  $("update-now").disabled = false;
};

// ---------------------------------------------------------------- Başlangıç

$("open-settings").onclick = () => $("settings").showModal();
$("limit").onchange = () => {
  const n = Math.round(Number($("limit").value));
  change({ imageLimit: Number.isFinite(n) && n > 0 ? Math.min(5000, Math.max(10, n)) : settings.imageLimit });
};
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
  settings = await invoke("get_settings");
  applySettings();
  render();
  await listen("search-part", ({ payload }) => {
    if (payload.search !== token) return;
    parts[payload.category] = payload;
    renderTabs();
    if (payload.category === "images") renderFilters();
    if (payload.category === tab) renderPanel();
    if (!downloading) renderBar();
  });
  await listen("download-progress", ({ payload: [done, total] }) => {
    if (!downloading) return;
    $("bar-progress").max = total;
    $("bar-progress").value = done;
    if (!$("cancel").disabled) status(`İndiriliyor: ${done} / ${total} resim`);
  });
  await listen("update-progress", ({ payload }) => updateState(`Yeni sürüm indiriliyor: %${payload}`));
  const version = await window.__TAURI__.app.getVersion();
  document.querySelectorAll(".version").forEach((v) => (v.textContent = version));
  checkUpdate();
})();
