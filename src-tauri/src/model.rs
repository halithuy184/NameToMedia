use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Candidate {
    pub id: String,
    pub label: String,
    pub description: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Image {
    pub id: String,
    /// "person", "logo", "company", "related" veya "web"
    pub group: &'static str,
    /// Resmin ait olduğu kurum; kişinin kendi resimlerinde boştur.
    pub about: String,
    pub title: String,
    pub thumb: String,
    #[serde(skip)]
    pub original: String,
    #[serde(skip)]
    pub large: String,
    pub width: u64,
    pub height: u64,
    pub page: String,
    pub author: String,
    pub license: String,
    pub license_url: String,
    pub provider: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct News {
    pub title: String,
    pub url: String,
    pub outlet: String,
    pub date: String,
    pub via: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Company {
    pub name: String,
    pub relation: String,
    pub description: String,
    pub industry: String,
    pub founded: String,
    pub place: String,
    pub website: String,
    pub page: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Fact {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Bio {
    pub text: String,
    pub page: String,
    pub facts: Vec<Fact>,
    pub facts_page: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Link {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Categories {
    pub images: bool,
    /// Bağlı kurumların logoları ve binaları
    pub company_images: bool,
    /// Sıradan web sayfalarındaki, telifli olabilecek resimler; kullanıcı açmadıkça taranmaz.
    pub web_images: bool,
    pub news: bool,
    pub companies: bool,
    pub bio: bool,
    pub links: bool,
}

impl Default for Categories {
    fn default() -> Self {
        Self { images: true, company_images: true, web_images: false, news: true, companies: true, bio: true, links: true }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Results {
    pub name: String,
    pub images: Vec<Image>,
    pub news: Vec<News>,
    pub companies: Vec<Company>,
    pub bio: Option<Bio>,
    pub links: Vec<Link>,
}
