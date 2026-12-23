//! Metin yardımcıları: Türkçe duyarlı sadeleştirme, isim eşleştirme, dosya adı temizliği.
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

/// Küçük harfe çevirir, aksanları kaldırır, harf ve rakam dışını boşluk yapar.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.to_lowercase().nfd().filter(|c| !is_combining_mark(*c)) {
        match c {
            'ı' => out.push('i'),
            'ø' => out.push('o'),
            'ł' => out.push('l'),
            'ß' => out.push_str("ss"),
            'æ' => out.push_str("ae"),
            c if c.is_alphanumeric() => out.push(c),
            '\'' | '’' => out.push(' '),
            _ => out.push(' '),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn in_order(hay: &[&str], needle: &[&str]) -> bool {
    // Kelimeler sırayla geçmeli; aralarında en çok iki kelime (ikinci ad gibi) olabilir.
    hay.iter().enumerate().any(|(start, w)| {
        if *w != needle[0] {
            return false;
        }
        let mut pos = start;
        needle[1..].iter().all(|n| {
            let end = (pos + 4).min(hay.len());
            match (pos + 1..end).find(|i| hay[*i] == *n) {
                Some(i) => {
                    pos = i;
                    true
                }
                None => false,
            }
        })
    })
}

/// Metinde isim geçiyor mu? "Ad Soyad" ve "Soyad, Ad" biçimlerini tanır.
pub fn mentions(text: &str, names: &[String]) -> bool {
    let text = fold(text);
    let hay: Vec<&str> = text.split(' ').collect();
    names.iter().any(|n| {
        let n = fold(n);
        let needle: Vec<&str> = n.split(' ').filter(|w| !w.is_empty()).collect();
        if needle.is_empty() {
            return false;
        }
        let mut rotated = needle.clone();
        rotated.rotate_right(1);
        in_order(&hay, &needle) || (needle.len() > 1 && in_order(&hay, &rotated))
    })
}

const NOT_PERSON: &[&str] = &[
    "airport", "havalimani", "havaalani", "university", "universitesi", "school", "lisesi", "okulu",
    "ilkokulu", "ortaokulu", "street", "caddesi", "sokagi", "bulvari", "boulevard", "stadium",
    "stadyumu", "hospital", "hastanesi", "bridge", "koprusu", "library", "kutuphanesi", "signature",
    "imza", "imzasi", "autograph", "logo", "map", "haritasi", "grave", "mezari", "plaque", "coat",
    "statue", "heykel", "heykeli", "bust", "bustu", "monument", "aniti", "tomb", "muzesi", "mural", "evi", "cemetery", "vapuru",
];

/// Başlık, kişinin kendisi yerine adını taşıyan bir yeri veya nesneyi mi anlatıyor?
pub fn is_namesake_thing(title: &str, names: &[String]) -> bool {
    let wanted = names.iter().map(|n| fold(n)).collect::<Vec<_>>().join(" ");
    fold(title)
        .split(' ')
        .any(|w| NOT_PERSON.contains(&w) && !wanted.split(' ').any(|q| q == w))
}

pub fn strip_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out
        .replace("&nbsp;", " ")
        .replace("&#160;", " ")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Üç işletim sisteminde de geçerli bir klasör/dosya adı üretir.
pub fn safe_file_name(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c })
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut name: String = cleaned.chars().take(80).collect();
    name = name.trim_matches(|c| c == '.' || c == ' ').to_string();
    let stem = name.split('.').next().unwrap_or("").trim().to_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit()));
    if name.is_empty() {
        "Arama".into()
    } else if reserved {
        format!("_{name}")
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn n(s: &str) -> Vec<String> {
        vec![s.to_string()]
    }

    #[test]
    fn turkish_letters_match_their_plain_forms() {
        assert_eq!(fold("İSTANBUL Işık Çağrı-Öğün"), "istanbul isik cagri ogun");
        assert!(mentions("Turkan Soray 1965.jpg", &n("Türkan Şoray")));
    }

    #[test]
    fn name_order_and_middle_names() {
        assert!(mentions("Sancar, Aziz (2015)", &n("Aziz Sancar")));
        assert!(mentions("Steven Paul Jobs", &n("Steve Jobs")) == false);
        assert!(mentions("Mustafa Kemal Atatürk", &n("Mustafa Atatürk")));
        assert!(!mentions("Aziz Yıldırım ve Ahmet Sancar", &n("Aziz Sancar")));
        assert!(!mentions("Azize Sancarlı", &n("Aziz Sancar")));
        assert!(!mentions("anything", &n("  ")));
    }

    #[test]
    fn places_named_after_people_are_dropped() {
        assert!(is_namesake_thing("Atatürk Airport terminal", &n("Atatürk")));
        assert!(!is_namesake_thing("Aziz Sancar 0060", &n("Aziz Sancar")));
        assert!(!is_namesake_thing("Boğaziçi Üniversitesi kampüs", &n("Boğaziçi Üniversitesi")));
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(safe_file_name("../../a:b*?"), "a b");
        assert_eq!(safe_file_name("con"), "_con");
        assert_eq!(safe_file_name("COM1.txt"), "_COM1.txt");
        assert_eq!(safe_file_name("..."), "Arama");
        assert_eq!(safe_file_name("Şükrü Saracoğlu"), "Şükrü Saracoğlu");
    }

    #[test]
    fn html_is_stripped() {
        assert_eq!(strip_html("<a href=\"x\">Ali &amp; Veli</a>"), "Ali & Veli");
    }
}
