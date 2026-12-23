//! Wikidata, Wikipedia, Wikimedia Commons, Openverse ve GDELT sorguları.
use crate::{model::*, net::get_json, text::*};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

const WIKIDATA: &str = "https://www.wikidata.org/w/api.php";
const COMMONS: &str = "https://commons.wikimedia.org/w/api.php";
const LANGS: [&str; 3] = ["tr", "en", "mul"];

type Http = reqwest::Client;
type Res<T> = Result<T, String>;

/// Aranan kişi veya kurum: Wikidata kaydı bulunduysa `claims` doludur.
#[derive(Clone, Default)]
pub struct Subject {
    pub id: Option<String>,
    pub entity: Value,
    pub names: Vec<String>,
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn label(entity: &Value, field: &str) -> String {
    LANGS
        .iter()
        .find_map(|l| entity[field][l]["value"].as_str())
        .unwrap_or_default()
        .to_string()
}

fn values<'a>(entity: &'a Value, prop: &str) -> Vec<&'a Value> {
    entity["claims"][prop]
        .as_array()
        .map(|a| {
            let mut v: Vec<_> = a.iter().filter(|c| c["rank"] != "deprecated").collect();
            v.sort_by_key(|c| c["rank"] != "preferred");
            v.into_iter()
                .map(|c| &c["mainsnak"]["datavalue"]["value"])
                .filter(|v| !v.is_null())
                .collect()
        })
        .unwrap_or_default()
}

fn ids(entity: &Value, prop: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    values(entity, prop)
        .iter()
        .filter_map(|v| v["id"].as_str().map(String::from))
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

fn text_value(entity: &Value, prop: &str) -> Option<String> {
    values(entity, prop).first().and_then(|v| v.as_str()).map(String::from)
}

/// Wikidata tarihini okunur yapar: "+1946-09-08T00:00:00Z" → "8 Eylül 1946".
pub fn wikidata_date(v: &Value) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "Ocak", "Şubat", "Mart", "Nisan", "Mayıs", "Haziran", "Temmuz", "Ağustos", "Eylül", "Ekim",
        "Kasım", "Aralık",
    ];
    let time = v["time"].as_str()?;
    let bc = time.starts_with('-');
    let mut parts = time.trim_start_matches(['+', '-']).split('T').next()?.split('-');
    let year: u32 = parts.next()?.parse().ok()?;
    let month: usize = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    let precision = v["precision"].as_u64().unwrap_or(9);
    if precision < 9 {
        return None;
    }
    let year = if bc { format!("MÖ {year}") } else { year.to_string() };
    let month = month.checked_sub(1).and_then(|m| MONTHS.get(m));
    Some(match (precision, month) {
        (11.., Some(m)) if day > 0 => format!("{day} {m} {year}"),
        (10.., Some(m)) => format!("{m} {year}"),
        _ => year,
    })
}

async fn entities(http: &Http, ids: &[String], props: &str) -> Res<HashMap<String, Value>> {
    let mut out = HashMap::new();
    for chunk in ids.chunks(50) {
        let data = get_json(
            http,
            WIKIDATA,
            &[
                ("action", "wbgetentities"),
                ("format", "json"),
                ("ids", &chunk.join("|")),
                ("props", props),
                ("languages", "tr|en|mul"),
            ],
        )
        .await?;
        if let Some(map) = data["entities"].as_object() {
            out.extend(map.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
    }
    Ok(out)
}

async fn labels(http: &Http, ids: &[String]) -> Res<HashMap<String, String>> {
    Ok(entities(http, ids, "labels")
        .await?
        .into_iter()
        .map(|(k, v)| (k, label(&v, "labels")))
        .filter(|(_, l)| !l.is_empty())
        .collect())
}

fn join_labels(ids: &[String], names: &HashMap<String, String>, max: usize) -> String {
    ids.iter()
        .filter_map(|i| names.get(i).cloned())
        .take(max)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Aynı ada sahip kişileri ve kurumları listeler; kişiler önce gelir.
pub async fn candidates(http: &Http, name: &str) -> Res<Vec<Candidate>> {
    let data = get_json(
        http,
        WIKIDATA,
        &[
            ("action", "wbsearchentities"),
            ("format", "json"),
            ("search", name),
            ("language", "tr"),
            ("uselang", "tr"),
            ("limit", "10"),
        ],
    )
    .await?;
    let found: Vec<Candidate> = data["search"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| Candidate { id: s(&r["id"]), label: s(&r["label"]), description: s(&r["description"]) })
        .collect();
    if found.is_empty() {
        return Ok(found);
    }
    let ids_: Vec<String> = found.iter().map(|c| c.id.clone()).collect();
    let info = entities(http, &ids_, "labels|aliases|claims").await?;
    let wanted = fold(name);
    let mut ranked: Vec<((bool, u8), Candidate)> = found
        .into_iter()
        .filter_map(|c| {
            let e = info.get(&c.id)?;
            let kinds = ids(e, "P31");
            // Soyadı, erkek/kadın adı ve anlam ayrımı sayfaları aranan şey değildir.
            const SKIP: [&str; 7] = ["Q4167836", "Q101352", "Q12308941", "Q11879590", "Q202444", "Q4167410", "Q3409032"];
            if kinds.iter().any(|k| SKIP.contains(&k.as_str())) {
                return None;
            }
            let human = kinds.iter().any(|k| k == "Q5");
            let org = ["P452", "P1454", "P169", "P112"].iter().any(|p| !values(e, p).is_empty());
            // Tam adaş önce: "Baykar" araması "Baykar Sivasliyan"dan önce şirketi getirmeli.
            let partial = !LANGS.iter().any(|l| {
                fold(e["labels"][l]["value"].as_str().unwrap_or_default()) == wanted
                    || e["aliases"][l].as_array().into_iter().flatten().any(|a| fold(a["value"].as_str().unwrap_or_default()) == wanted)
            });
            Some(((partial, if human { 0 } else if org { 1 } else { 2 }), c))
        })
        .collect();
    ranked.sort_by_key(|r| r.0);
    // Kişi veya kurum bulunduysa albüm, gemi gibi kayıtlar listeyi kalabalıklaştırmasın.
    if ranked.iter().any(|r| r.0 .1 < 2) {
        ranked.retain(|r| r.0 .1 < 2);
    }
    Ok(ranked.into_iter().take(6).map(|r| r.1).collect())
}

pub async fn subject(http: &Http, query: &str, id: Option<String>) -> Res<Subject> {
    let mut out = Subject { id: id.clone(), ..Default::default() };
    if let Some(id) = id {
        out.entity = entities(http, &[id.clone()], "labels|descriptions|claims|sitelinks")
            .await?
            .remove(&id)
            .unwrap_or_default();
        for l in LANGS {
            if let Some(n) = out.entity["labels"][l]["value"].as_str() {
                if !out.names.iter().any(|x| x == n) {
                    out.names.push(n.into());
                }
            }
        }
    }
    if out.names.is_empty() || fold(query).contains(' ') {
        out.names.push(query.into());
    }
    Ok(out)
}

// ---------------------------------------------------------------- Resimler

fn clean_url(u: &str) -> String {
    u.split("?utm_").next().unwrap_or(u).to_string()
}

/// Commons, asıl dosyalar yerine hazır genişliklerin indirilmesini ister
/// (https://w.wiki/GHai). Resmi büyütmeyen en geniş hazır boy seçilir.
fn commons_large(thumb: &str, original: &str, width: u64) -> String {
    match [1920, 1280, 960].iter().find(|w| width > **w) {
        Some(w) if thumb.contains("/500px-") => thumb.replacen("/500px-", &format!("/{w}px-"), 1),
        _ => original.to_string(),
    }
}

fn commons_image(page: &Value) -> Option<(Image, String)> {
    let info = &page["imageinfo"][0];
    if !matches!(info["mime"].as_str()?, "image/jpeg" | "image/png" | "image/webp") {
        return None;
    }
    let (width, height) = (info["width"].as_u64()?, info["height"].as_u64()?);
    if width.min(height) < 200 {
        return None;
    }
    let meta = |k: &str| strip_html(info["extmetadata"][k]["value"].as_str().unwrap_or_default());
    let file = page["title"].as_str()?.trim_start_matches("File:");
    let title = file.rsplit_once('.').map_or(file, |x| x.0).replace('_', " ");
    let original = clean_url(info["url"].as_str()?);
    let thumb = clean_url(info["thumburl"].as_str().unwrap_or(&original));
    let context = format!("{} | {}", title, meta("ImageDescription"));
    Some((
        Image {
            id: format!("c{}", page["pageid"].as_u64()?),
            large: commons_large(&thumb, &original, width),
            title,
            thumb,
            original,
            width,
            height,
            page: s(&info["descriptionurl"]),
            author: meta("Artist"),
            license: meta("LicenseShortName"),
            license_url: meta("LicenseUrl"),
            provider: "Wikimedia Commons".into(),
        },
        context,
    ))
}

async fn commons_pages(http: &Http, extra: &[(&str, &str)], limit: usize) -> Res<Vec<(Image, String)>> {
    let mut out: Vec<(Image, String)> = vec![];
    let mut cont: Vec<(String, String)> = vec![];
    // Resim dışı dosyalar elenebildiği için birkaç sayfa daha bakılır, ama sınırsız değil.
    for _ in 0..(limit / 50 + 2) {
        let mut q: Vec<(&str, &str)> = vec![
            ("action", "query"),
            ("format", "json"),
            ("prop", "imageinfo"),
            ("iiprop", "url|size|mime|extmetadata"),
            ("iiurlwidth", "500"),
            ("iiextmetadatafilter", "Artist|LicenseShortName|LicenseUrl|ImageDescription"),
        ];
        q.extend_from_slice(extra);
        q.extend(cont.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        let data = get_json(http, COMMONS, &q).await?;
        if let Some(pages) = data["query"]["pages"].as_object() {
            let mut pages: Vec<&Value> = pages.values().collect();
            pages.sort_by_key(|p| p["index"].as_i64().unwrap_or(0));
            out.extend(pages.into_iter().filter_map(commons_image));
        }
        cont = data["continue"]
            .as_object()
            .map(|c| c.iter().map(|(k, v)| (k.clone(), v.as_str().map_or(v.to_string(), String::from))).collect())
            .unwrap_or_default();
        if cont.is_empty() || out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

/// "X in 2015", "X by year" gibi, kişinin kendisini gösteren alt kategoriler.
fn is_portrait_subcategory(root: &str, sub: &str) -> bool {
    let person = root.split(" (").next().unwrap_or(root);
    ["in", "by", "at", "with", "during"]
        .iter()
        .any(|w| sub.starts_with(&format!("{person} {w} ")))
        || sub == format!("Portraits of {person}")
        || sub == format!("Portrait photographs of {person}")
}

async fn subcategories(http: &Http, root: &str, parent: &str) -> Res<Vec<String>> {
    let data = get_json(
        http,
        COMMONS,
        &[
            ("action", "query"),
            ("format", "json"),
            ("list", "categorymembers"),
            ("cmtitle", &format!("Category:{parent}")),
            ("cmtype", "subcat"),
            ("cmlimit", "200"),
        ],
    )
    .await?;
    Ok(data["query"]["categorymembers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["title"].as_str())
        .map(|t| t.trim_start_matches("Category:").to_string())
        .filter(|t| is_portrait_subcategory(root, t))
        .collect())
}

async fn category_images(http: &Http, category: &str, limit: usize) -> Res<Vec<(Image, String)>> {
    let mut queue = std::collections::VecDeque::from([(category.to_string(), 0)]);
    let mut seen = HashSet::from([category.to_string()]);
    let mut out = vec![];
    let mut visited = 0;
    while let Some((cat, depth)) = queue.pop_front() {
        let title = format!("Category:{cat}");
        let images = [
            ("generator", "categorymembers"),
            ("gcmtitle", title.as_str()),
            ("gcmtype", "file"),
            ("gcmlimit", "50"),
        ];
        let left = limit.saturating_sub(out.len());
        out.extend(commons_pages(http, &images, left).await?);
        visited += 1;
        if out.len() >= limit || visited >= 10 {
            break;
        }
        if depth < 2 {
            for sub in subcategories(http, category, &cat).await? {
                if seen.insert(sub.clone()) {
                    queue.push_back((sub, depth + 1));
                }
            }
        }
    }
    Ok(out)
}

async fn commons_search(http: &Http, query: &str, limit: usize) -> Res<Vec<(Image, String)>> {
    let q = [
        ("generator", "search"),
        ("gsrsearch", query),
        ("gsrnamespace", "6"),
        ("gsrlimit", "50"),
    ];
    commons_pages(http, &q, limit).await
}

async fn openverse(http: &Http, subject: &Subject, limit: usize) -> Res<Vec<Image>> {
    let mut out = vec![];
    let q = format!("\"{}\"", subject.names[0].replace('"', " "));
    for page in 1..=limit.div_ceil(20).min(3) {
        let data = get_json(
            http,
            "https://api.openverse.org/v1/images/",
            &[
                ("q", q.as_str()),
                ("page_size", "20"),
                ("page", &page.to_string()),
                ("excluded_source", "wikimedia"),
            ],
        )
        .await?;
        for r in data["results"].as_array().into_iter().flatten() {
            let title = s(&r["title"]);
            let tags: Vec<&str> =
                r["tags"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str()).collect();
            let tagged = tags.iter().any(|t| {
                mentions(t, &subject.names)
                    // Flickr etiketleri boşluksuz olabilir: "azizsancar"
                    || subject.names.iter().any(|n| fold(n).replace(' ', "") == fold(t))
            });
            if !(mentions(&title, &subject.names) || tagged) || is_namesake_thing(&title, &subject.names) {
                continue;
            }
            let url = s(&r["url"]);
            if !url.starts_with("https://") {
                continue;
            }
            let version = s(&r["license_version"]);
            let code = s(&r["license"]);
            let license = match code.as_str() {
                "pdm" => "Public Domain Mark".to_string(),
                "cc0" => "CC0".to_string(),
                c => format!("CC {} {}", c.to_uppercase(), version),
            };
            out.push(Image {
                id: format!("o{}", s(&r["id"])),
                title,
                thumb: s(&r["thumbnail"]),
                large: url.clone(),
                original: url,
                width: r["width"].as_u64().unwrap_or(0),
                height: r["height"].as_u64().unwrap_or(0),
                page: s(&r["foreign_landing_url"]),
                author: s(&r["creator"]),
                license,
                license_url: s(&r["license_url"]),
                provider: format!("Openverse / {}", s(&r["source"])),
            });
        }
        if page as u64 >= data["page_count"].as_u64().unwrap_or(0) {
            break;
        }
    }
    Ok(out)
}

pub async fn images(http: &Http, subject: &Subject, limit: usize) -> Res<Vec<Image>> {
    let portrait = text_value(&subject.entity, "P18");
    let category = text_value(&subject.entity, "P373");
    let phrase = subject
        .names
        .iter()
        .map(|n| format!("\"{}\"", n.replace('"', " ")))
        .collect::<Vec<_>>()
        .join(" OR ");
    let text_query = format!("filetype:bitmap {phrase}");
    let depicts_query = subject.id.as_ref().map(|id| format!("filetype:bitmap haswbstatement:P180={id}"));

    let main = async {
        match &portrait {
            Some(f) => commons_pages(http, &[("titles", &format!("File:{f}"))], 1).await,
            None => Ok(vec![]),
        }
    };
    let cat = async {
        match &category {
            Some(c) => category_images(http, c, limit).await,
            None => Ok(vec![]),
        }
    };
    // Commons aynı adresten eşzamanlı aramaları reddedebiliyor; iki arama sırayla yapılır.
    let searches = async {
        let depicts = match &depicts_query {
            Some(q) => commons_search(http, q, limit).await,
            None => Ok(vec![]),
        };
        (depicts, commons_search(http, &text_query, limit).await)
    };
    let (main, cat, (depicts, text), open) =
        tokio::join!(main, cat, searches, openverse(http, subject, limit));
    let mut failures = vec![];
    let mut take = |r: Res<Vec<(Image, String)>>| {
        r.unwrap_or_else(|e| {
            failures.push(e);
            vec![]
        })
    };
    // Kişiye elle bağlanmış dosyalara güvenilir; serbest metin aramasında isim şartı aranır.
    // Kategoride olup başlığı da açıklaması da kişiyi anmayanlar (ör. aynı törendeki
    // başka biri) sona atılır; yeterince isabetli resim varsa hiç gösterilmez.
    let main = take(main);
    let about = |text: &str| mentions(text, &subject.names);
    let (named, mut unnamed): (Vec<_>, Vec<_>) = [take(cat), take(depicts)]
        .concat()
        .into_iter()
        .partition(|(_, ctx)| about(ctx));
    if named.len() >= 10 {
        unnamed.clear();
    }
    let trusted = main.into_iter().chain(named);
    let searched: Vec<_> = take(text).into_iter().filter(|(_, ctx)| about(ctx)).collect();
    let open = open.unwrap_or_else(|e| {
        failures.push(e);
        vec![]
    });
    let mut seen = HashSet::new();
    let mut all: Vec<Image> = trusted
        .chain(searched)
        .chain(unnamed)
        .map(|(i, _)| i)
        .filter(|i| !is_namesake_thing(&i.title, &subject.names))
        .chain(open)
        .filter(|i| seen.insert(i.original.clone()))
        .collect();
    all.truncate(limit);
    match (all.is_empty(), failures.into_iter().next()) {
        (true, Some(e)) => Err(e),
        _ => Ok(all),
    }
}

// ---------------------------------------------------------------- Haberler

static GDELT_LAST: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);

/// GDELT beş saniyede bir istek kabul eder; istekler sıraya alınır.
async fn gdelt(http: &Http, subject: &Subject) -> Res<Vec<News>> {
    let query = format!("\"{}\"", subject.names[0].replace('"', " "));
    let mut last = GDELT_LAST.lock().await;
    for _ in 0..3 {
        if let Some(t) = *last {
            tokio::time::sleep(Duration::from_millis(5500).saturating_sub(t.elapsed())).await;
        }
        let resp = http
            .get("https://api.gdeltproject.org/api/v2/doc/doc")
            .query(&[
                ("query", query.as_str()),
                ("mode", "artlist"),
                ("format", "json"),
                ("maxrecords", "100"),
                ("sort", "datedesc"),
                ("timespan", "3months"),
            ])
            .timeout(Duration::from_secs(20))
            .send()
            .await;
        *last = Some(Instant::now());
        let Ok(resp) = resp else { continue };
        if !resp.status().is_success() {
            continue;
        }
        // Hata iletileri de 200 koduyla ve düz metin olarak gelebiliyor.
        let Ok(data) = serde_json::from_str::<Value>(&resp.text().await.unwrap_or_default()) else {
            continue;
        };
        return Ok(data["articles"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|a| {
                let d = s(&a["seendate"]);
                News {
                    title: s(&a["title"]).split_whitespace().collect::<Vec<_>>().join(" "),
                    url: s(&a["url"]),
                    outlet: s(&a["domain"]),
                    date: match (d.get(0..4), d.get(4..6), d.get(6..8)) {
                        (Some(y), Some(m), Some(g)) => format!("{g}.{m}.{y}"),
                        _ => String::new(),
                    },
                    via: "GDELT".into(),
                }
            })
            .collect());
    }
    Err("Güncel haber servisi (GDELT) şu an yanıt vermiyor.".into())
}

/// `{{...}}` şablonunu en üst düzeydeki `|` işaretlerinden böler.
fn split_template(body: &str) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0i32, 0, vec![]);
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match &bytes[i..(i + 2).min(bytes.len())] {
            b"{{" | b"[[" => {
                depth += 1;
                i += 2;
                continue;
            }
            b"}}" | b"]]" => {
                depth -= 1;
                i += 2;
                continue;
            }
            _ => {}
        }
        if bytes[i] == b'|' && depth == 0 {
            out.push(&body[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    out.push(&body[start..]);
    out
}

fn plain_wikitext(v: &str) -> String {
    let mut out = v.replace("'''", "").replace("''", "");
    while let Some(a) = out.find("[[") {
        let Some(len) = out[a..].find("]]") else { break };
        let inner = out[a + 2..a + len].rsplit('|').next().unwrap_or("").to_string();
        out.replace_range(a..a + len + 2, &inner);
    }
    strip_html(&out)
}

/// Wikipedia maddesinde kaynak gösterilen haberleri çıkarır.
pub fn cited_news(wikitext: &str) -> Vec<News> {
    let mut out = vec![];
    for (at, _) in wikitext.match_indices("{{") {
        let body = &wikitext[at + 2..];
        let name = body.split(['|', '}']).next().unwrap_or("").trim().to_lowercase().replace('_', " ");
        if !matches!(name.as_str(), "cite news" | "haber kaynağı") {
            continue;
        }
        let mut depth = 1;
        let mut end = None;
        let b = body.as_bytes();
        let mut i = 0;
        while i + 1 < b.len() {
            match &b[i..i + 2] {
                b"{{" => {
                    depth += 1;
                    i += 2;
                }
                b"}}" => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i);
                        break;
                    }
                    i += 2;
                }
                _ => i += 1,
            }
        }
        let Some(end) = end else { continue };
        let params: HashMap<String, String> = split_template(&body[..end])
            .into_iter()
            .skip(1)
            .filter_map(|p| p.split_once('='))
            .map(|(k, v)| (k.trim().to_lowercase(), plain_wikitext(v)))
            .filter(|(_, v)| !v.is_empty())
            .collect();
        let get = |keys: &[&str]| keys.iter().find_map(|k| params.get(*k).cloned()).unwrap_or_default();
        let (title, url) = (get(&["başlık", "title"]), get(&["url"]));
        if title.is_empty() || !(url.starts_with("http://") || url.starts_with("https://")) {
            continue;
        }
        let host = url::Url::parse(&url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
            .unwrap_or_default();
        let outlet = get(&["gazete", "çalışma", "newspaper", "work", "yayıncı", "publisher", "website", "ajans", "agency"]);
        out.push(News {
            title,
            url,
            outlet: if outlet.is_empty() { host } else { outlet },
            date: get(&["tarih", "date"]),
            via: "Wikipedia".into(),
        });
    }
    out
}

async fn wikipedia_news(http: &Http, subject: &Subject) -> Res<Vec<News>> {
    let mut out = vec![];
    for lang in ["tr", "en"] {
        let Some(title) = subject.entity["sitelinks"][format!("{lang}wiki")]["title"].as_str() else {
            continue;
        };
        let data = get_json(
            http,
            &format!("https://{lang}.wikipedia.org/w/api.php"),
            &[
                ("action", "query"),
                ("format", "json"),
                ("formatversion", "2"),
                ("prop", "revisions"),
                ("rvprop", "content"),
                ("rvslots", "main"),
                ("titles", title),
            ],
        )
        .await?;
        let text = &data["query"]["pages"][0]["revisions"][0]["slots"]["main"]["content"];
        out.extend(cited_news(text.as_str().unwrap_or_default()));
    }
    Ok(out)
}

/// Dönen ikinci değer, kaynaklardan biri yanıt vermediyse kullanıcıya gösterilecek nottur.
pub async fn news(http: &Http, subject: &Subject) -> Res<(Vec<News>, Option<String>)> {
    let (recent, cited) = tokio::join!(gdelt(http, subject), wikipedia_news(http, subject));
    let note = recent.as_ref().err().or(cited.as_ref().err()).cloned();
    let mut urls = HashSet::new();
    let mut titles = HashSet::new();
    let mut fresh = |list: Vec<News>, max: usize| -> Vec<News> {
        // Başlığında isim geçen haberler öne alınır.
        let (named, other): (Vec<_>, Vec<_>) =
            list.into_iter().partition(|n| mentions(&n.title, &subject.names));
        named
            .into_iter()
            .chain(other)
            .filter(|n| !n.title.is_empty() && urls.insert(n.url.clone()) && titles.insert(fold(&n.title)))
            .take(max)
            .collect()
    };
    let mut all = fresh(recent.unwrap_or_default(), 60);
    all.extend(fresh(cited.unwrap_or_default(), 60));
    match (all.is_empty(), note) {
        (true, Some(e)) => Err(e),
        (_, note) => Ok((all, note)),
    }
}

// ---------------------------------------------------------------- Şirketler

pub async fn companies(http: &Http, subject: &Subject) -> Res<Vec<Company>> {
    let Some(id) = &subject.id else { return Ok(vec![]) };
    const ROLES: [(&str, &str); 6] = [
        ("P112", "Kurucusu"),
        ("P169", "CEO"),
        ("P488", "Başkanı"),
        ("P1037", "Yöneticisi"),
        ("P3320", "Yönetim kurulu üyesi"),
        ("P127", "Sahibi"),
    ];
    let query = format!(
        "haswbstatement:{}",
        ROLES.iter().map(|(p, _)| format!("{p}={id}")).collect::<Vec<_>>().join("|")
    );
    let hits = get_json(
        http,
        WIKIDATA,
        &[
            ("action", "query"),
            ("format", "json"),
            ("list", "search"),
            ("srsearch", &query),
            ("srnamespace", "0"),
            ("srlimit", "40"),
        ],
    )
    .await?;
    let mut order: Vec<String> = hits["query"]["search"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|h| h["title"].as_str().map(String::from))
        .collect();
    let owned = ids(&subject.entity, "P1830");
    let worked = ids(&subject.entity, "P108");
    let is_org = |e: &Value| {
        ["P452", "P1454", "P169", "P112", "P1128", "P159", "P488"].iter().any(|p| !values(e, p).is_empty())
    };
    let human = ids(&subject.entity, "P31").iter().any(|k| k == "Q5");
    if !human && is_org(&subject.entity) {
        order.insert(0, id.clone());
    }
    order.extend(owned.iter().take(20).cloned());
    order.extend(worked.iter().take(20).cloned());
    let mut seen = HashSet::new();
    order.retain(|i| seen.insert(i.clone()));

    let info = entities(http, &order, "labels|descriptions|claims").await?;
    let refs: Vec<String> = order
        .iter()
        .filter_map(|i| info.get(i))
        .flat_map(|e| ["P452", "P159"].iter().flat_map(|p| ids(e, p).into_iter().take(3)).collect::<Vec<_>>())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let names = labels(http, &refs).await?;

    Ok(order
        .iter()
        .filter_map(|cid| {
            let e = info.get(cid)?;
            let name = label(e, "labels");
            let mut roles: Vec<&str> =
                ROLES.iter().filter(|(p, _)| ids(e, p).contains(id)).map(|(_, r)| *r).collect();
            if owned.contains(cid) && !roles.contains(&"Sahibi") {
                roles.push("Sahibi");
            }
            if worked.contains(cid) {
                roles.push("Çalıştığı kurum");
            }
            if cid == id {
                roles = vec!["Aranan kurum"];
            }
            if name.is_empty() || roles.is_empty() || !(is_org(e) || worked.contains(cid)) {
                return None;
            }
            Some(Company {
                name,
                relation: roles.join(", "),
                description: label(e, "descriptions"),
                industry: join_labels(&ids(e, "P452"), &names, 3),
                founded: values(e, "P571").first().and_then(|v| wikidata_date(v)).unwrap_or_default(),
                place: join_labels(&ids(e, "P159"), &names, 1),
                website: text_value(e, "P856").unwrap_or_default(),
                page: format!("https://www.wikidata.org/wiki/{cid}"),
            })
        })
        .collect())
}

// ---------------------------------------------------------------- Biyografi ve bağlantılar

pub async fn bio(http: &Http, subject: &Subject) -> Res<Option<Bio>> {
    let Some(id) = &subject.id else { return Ok(None) };
    let e = &subject.entity;
    let mut out = Bio { facts_page: format!("https://www.wikidata.org/wiki/{id}"), ..Default::default() };

    for lang in ["tr", "en"] {
        let Some(title) = e["sitelinks"][format!("{lang}wiki")]["title"].as_str() else { continue };
        let data = get_json(
            http,
            &format!("https://{lang}.wikipedia.org/w/api.php"),
            &[
                ("action", "query"),
                ("format", "json"),
                ("formatversion", "2"),
                ("prop", "extracts|info"),
                ("inprop", "url"),
                ("exintro", "1"),
                ("explaintext", "1"),
                ("redirects", "1"),
                ("titles", title),
            ],
        )
        .await?;
        let page = &data["query"]["pages"][0];
        let text = s(&page["extract"]).trim().to_string();
        if !text.is_empty() {
            out.text = text;
            out.page = s(&page["fullurl"]);
            break;
        }
    }

    const LINKED: [(&str, &str, usize); 6] = [
        ("P19", "Doğum yeri", 1),
        ("P27", "Vatandaşlık", 3),
        ("P106", "Meslek", 6),
        ("P69", "Eğitim", 6),
        ("P39", "Görevler", 8),
        ("P166", "Ödüller", 10),
    ];
    let refs: Vec<String> = LINKED
        .iter()
        .flat_map(|(p, _, n)| ids(e, p).into_iter().take(*n))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let names = labels(http, &refs).await?;
    let mut fact = |l: &str, v: String| {
        if !v.is_empty() {
            out.facts.push(Fact { label: l.into(), value: v });
        }
    };
    let date = |p: &str| values(e, p).first().and_then(|v| wikidata_date(v)).unwrap_or_default();
    fact("Tanım", label(e, "descriptions"));
    fact("Doğum tarihi", date("P569"));
    fact("Ölüm tarihi", date("P570"));
    fact("Kuruluş", date("P571"));
    for (p, l, n) in LINKED {
        fact(l, join_labels(&ids(e, p), &names, n));
    }
    Ok((!out.text.is_empty() || !out.facts.is_empty()).then_some(out))
}

pub fn links(subject: &Subject) -> Vec<Link> {
    const SITES: [(&str, &str, &str); 12] = [
        ("P856", "Resmî site", ""),
        ("P2002", "X (Twitter)", "https://x.com/"),
        ("P2003", "Instagram", "https://www.instagram.com/"),
        ("P2013", "Facebook", "https://www.facebook.com/"),
        ("P2397", "YouTube", "https://www.youtube.com/channel/"),
        ("P7085", "TikTok", "https://www.tiktok.com/@"),
        ("P6634", "LinkedIn", "https://www.linkedin.com/in/"),
        ("P4264", "LinkedIn (şirket)", "https://www.linkedin.com/company/"),
        ("P2037", "GitHub", "https://github.com/"),
        ("P345", "IMDb", "https://www.imdb.com/name/"),
        ("P1902", "Spotify", "https://open.spotify.com/artist/"),
        ("P1960", "Google Akademik", "https://scholar.google.com/citations?user="),
    ];
    let mut out: Vec<Link> = SITES
        .iter()
        .filter_map(|(p, l, prefix)| {
            let v = text_value(&subject.entity, p)?;
            Some(Link { label: (*l).into(), url: format!("{prefix}{v}") })
        })
        .collect();
    for (lang, l) in [("tr", "Vikipedi (Türkçe)"), ("en", "Wikipedia (İngilizce)")] {
        if let Some(t) = subject.entity["sitelinks"][format!("{lang}wiki")]["title"].as_str() {
            if let Ok(mut u) = url::Url::parse(&format!("https://{lang}.wikipedia.org/")) {
                u.set_path(&format!("wiki/{}", t.replace(' ', "_")));
                out.push(Link { label: l.into(), url: u.into() });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dates_follow_their_precision() {
        let d = |t: &str, p: u64| wikidata_date(&json!({"time": t, "precision": p}));
        assert_eq!(d("+1946-09-08T00:00:00Z", 11).unwrap(), "8 Eylül 1946");
        assert_eq!(d("+1976-04-00T00:00:00Z", 10).unwrap(), "Nisan 1976");
        assert_eq!(d("+1976-00-00T00:00:00Z", 9).unwrap(), "1976");
        assert_eq!(d("-0044-03-15T00:00:00Z", 11).unwrap(), "15 Mart MÖ 44");
        assert_eq!(d("+1900-00-00T00:00:00Z", 7), None);
    }

    #[test]
    fn cited_news_reads_both_languages() {
        let w = "Metin{{Haber kaynağı|başlık=Nobel [[Nobel Ödülü|ödülü]] geldi|url=https://www.ornek.com/a|tarih=7 Ekim 2015|gazete=''Örnek''}} ve \
                 {{cite news |title=DNA {{lang|en|repair}} |url=https://x.org/b |work=[[The Times]]}} \
                 {{cite web|title=Haber değil|url=https://x.org/c}} {{cite news|title=Bozuk|url=javascript:x}} {{cite news|title=Kapanmamış|url=https://y";
        let n = cited_news(w);
        assert_eq!(n.len(), 2);
        assert_eq!((n[0].title.as_str(), n[0].outlet.as_str()), ("Nobel ödülü geldi", "Örnek"));
        assert_eq!((n[1].url.as_str(), n[1].outlet.as_str()), ("https://x.org/b", "The Times"));
    }

    #[test]
    fn large_version_never_upscales() {
        let t = "https://thumb.wikimedia.org/a/500px-X.jpg";
        assert!(commons_large(t, "orig", 4000).contains("/1920px-"));
        assert!(commons_large(t, "orig", 1200).contains("/960px-"));
        assert_eq!(commons_large(t, "orig", 900), "orig");
    }

    #[test]
    fn only_portrait_subcategories() {
        assert!(is_portrait_subcategory("Barack Obama", "Barack Obama in 2009"));
        assert!(is_portrait_subcategory("Barack Obama", "Barack Obama by year"));
        assert!(!is_portrait_subcategory("Barack Obama", "Barack Obama Presidential Center"));
    }

    /// Gerçek servislere bağlanır: `cargo test -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn live_search() {
        let http = crate::net::client();
        let c = candidates(&http, "Aziz Sancar").await.unwrap();
        println!("{c:#?}");
        let sub = subject(&http, "Aziz Sancar", Some(c[0].id.clone())).await.unwrap();
        let t = Instant::now();
        let timed = async { (images(&http, &sub, 50).await, t.elapsed()) };
        let ((i, took), n, b) = tokio::join!(timed, news(&http, &sub), bio(&http, &sub));
        let i = i.unwrap();
        println!("resimler {took:?}, hepsi {:?}", t.elapsed());
        println!("{} resim", i.len());
        for x in &i {
            println!("  {} [{}] {}", x.title, x.provider, x.license);
        }
        println!("haber: {:?}", n.as_ref().map(|(l, e)| (l.len(), e.clone())));
        let b = b.unwrap().unwrap();
        println!("{:#?} {:#?}", b.facts, links(&sub));
        assert!(i.len() >= 5 && b.text.contains("Sancar"));
    }

    #[tokio::test]
    #[ignore]
    async fn live_images_show_the_person() {
        let http = crate::net::client();
        let c = candidates(&http, "Barış Manço").await.unwrap();
        println!("{c:?}");
        let sub = subject(&http, "Barış Manço", Some(c[0].id.clone())).await.unwrap();
        let list = images(&http, &sub, 50).await.unwrap();
        for x in &list {
            println!("  {}", x.title);
        }
        assert!(!list.is_empty());
    }

    async fn show_companies(q: &str) {
        let http = crate::net::client();
        let t = Instant::now();
        let c = candidates(&http, q).await.unwrap();
        println!("{q} → {} ({:?})", c[0].description, t.elapsed());
        let sub = subject(&http, q, Some(c[0].id.clone())).await.unwrap();
        let list = companies(&http, &sub).await.unwrap();
        println!("{} kayıt ({:?})", list.len(), t.elapsed());
        for x in &list {
            println!("  {} | {} | {} | {} | {}", x.name, x.relation, x.industry, x.founded, x.place);
        }
        assert!(!list.is_empty());
    }

    #[tokio::test]
    #[ignore]
    async fn live_companies_of_person() {
        show_companies("Elon Musk").await;
    }

    #[tokio::test]
    #[ignore]
    async fn live_company_itself() {
        show_companies("Baykar").await;
    }
}
