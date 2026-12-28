use super::*;
use std::sync::mpsc;

struct Page {
    runtime: tokio::runtime::Runtime,
    share: Arc<WifiShare>,
    folder: PathBuf,
    announced: mpsc::Receiver<usize>,
}

impl Page {
    fn open(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("mirra-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let share = Arc::new(WifiShare::default());
        let (tell, announced) = mpsc::channel();
        // Windows asks about the firewall for any other address.
        start_on(
            Ipv4Addr::LOCALHOST,
            runtime.handle(),
            Arc::clone(&share),
            ResolvedLanguage::Vi,
            folder.join("received"),
            move |count, _| tell.send(count).unwrap(),
        )
        .unwrap();
        Self {
            runtime,
            share,
            folder,
            announced,
        }
    }

    fn address(&self) -> String {
        self.share.view().address.unwrap()
    }

    fn get(&self, address: &str) -> (u16, String, Vec<u8>) {
        self.runtime.block_on(async {
            let reply = reqwest::get(address).await.unwrap();
            let about = reply.headers().get("content-disposition");
            let about = about.map_or("", |v| v.to_str().unwrap()).to_owned();
            let status = reply.status().as_u16();
            (status, about, reply.bytes().await.unwrap().to_vec())
        })
    }

    fn send(&self, name: &str, body: Vec<u8>) -> u16 {
        let address = format!("{}/send?name={}", self.address(), http::escape(name));
        self.runtime.block_on(async {
            let request = reqwest::Client::new()
                .post(address)
                // As Safari does; this client leaves it out for an empty file.
                .header("Content-Length", body.len())
                .body(body);
            request.send().await.unwrap().status().as_u16()
        })
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.share.close();
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

#[test]
fn hands_out_only_what_was_offered() {
    let page = Page::open("out");
    // Larger than one piece, with a name that needs escaping.
    let content: Vec<u8> = (0..700_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let path = page.folder.join("Báo cáo \"1\", ảnh.png".replace('"', "'"));
    std::fs::write(&path, &content).unwrap();
    page.share.offer(&[path]);
    let base = page.address();

    let (status, _, html) = page.get(&base);
    let html = String::from_utf8(html).unwrap();
    assert!(status == 200 && html.contains("lang=\"vi\"") && !html.contains("{{"));
    // A capital letter from the iPhone's keyboard does no harm.
    let (origin, word) = base.rsplit_once('/').unwrap();
    assert_eq!(
        page.get(&format!("{origin}/{}", word.to_uppercase())).0,
        200
    );
    assert!(!page.share.view().is_page_open);

    let (_, _, list) = page.get(&format!("{base}/list"));
    let list: serde_json::Value = serde_json::from_slice(&list).unwrap();
    assert_eq!(list[0]["bytes"], 700_000);
    assert_eq!(list[0]["picture"], true);
    assert!(page.share.view().is_page_open);

    let id = &list[0]["id"];
    let (status, about, body) = page.get(&format!("{base}/file/{id}"));
    assert!(status == 200 && body == content);
    assert!(about.starts_with("attachment; filename*=UTF-8''B%C3%A1o%20c%C3%A1o"));
    assert!(page.share.view().offered[0].is_fetched);
    let (_, about, body) = page.get(&format!("{base}/picture/{id}"));
    assert!(about.is_empty() && body == content);

    for wrong in ["/wrong/list", "/", "/favicon.ico"] {
        assert_eq!(page.get(&format!("{origin}{wrong}")).0, 404, "{wrong}");
    }
    for wrong in ["file/999", "file/..%2F..%2Fsecret", "file", "other"] {
        assert_eq!(page.get(&format!("{base}/{wrong}")).0, 404, "{wrong}");
    }
}

#[test]
fn saves_what_the_iphone_sends() {
    let page = Page::open("in");
    let received = page.folder.join("received");
    let content = vec![42; 900_000];
    assert_eq!(page.send("IMG_1.JPG", content.clone()), 200);
    assert_eq!(page.send("IMG_1.JPG", b"second".to_vec()), 200);
    assert_eq!(page.send("../../outside.txt", b"inside".to_vec()), 200);
    assert_eq!(page.send("empty", Vec::new()), 200);
    assert_eq!(std::fs::read(received.join("IMG_1.JPG")).unwrap(), content);
    let second = std::fs::read(received.join("IMG_1 (2).JPG")).unwrap();
    assert_eq!(second, b"second");
    // Nothing next to the folder, and no unfinished file in it.
    assert_eq!(std::fs::read_dir(&page.folder).unwrap().count(), 1);
    assert_eq!(std::fs::read_dir(&received).unwrap().count(), 4);
    assert_eq!(page.share.view().received.len(), 4);
    // One message for all of them.
    let wait = Duration::from_secs(10);
    assert_eq!(page.announced.recv_timeout(wait).unwrap(), 4);
}

#[test]
fn a_file_cut_off_halfway_is_not_kept() {
    let page = Page::open("cut");
    let address = reqwest::Url::parse(&page.address()).unwrap();
    page.runtime.block_on(async {
        let port = address.port().unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let head = format!(
            "POST {}/send?name=a.mov HTTP/1.1\r\nContent-Length: 1000\r\n\r\nhalf",
            address.path()
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 500"));
    });
    let left = std::fs::read_dir(page.folder.join("received")).unwrap();
    assert_eq!(left.count(), 0);
    assert!(page.share.view().received.is_empty());
}

#[test]
fn closing_ends_the_page() {
    let page = Page::open("close");
    let address = page.address();
    assert_eq!(page.get(&address).0, 200);
    page.share.close();
    let is_gone = (0..40).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        // The page of another test may be at the same port now. It does not know this address.
        page.runtime.block_on(async {
            reqwest::get(&address)
                .await
                .map_or(true, |reply| reply.status() == 404)
        })
    });
    assert!(is_gone);
}

#[test]
fn file_names_are_safe_on_windows() {
    assert_eq!(file_name("Ảnh cưới.HEIC"), "Ảnh cưới.HEIC");
    assert_eq!(file_name("a/b\\c:d?.txt"), "a_b_c_d_.txt");
    assert_eq!(file_name("con.txt"), "_con.txt");
    assert_eq!(file_name("LPT1"), "_LPT1");
    assert_eq!(file_name("line\r\nbreak"), "linebreak");
    assert_eq!(file_name(".. "), "iPhone");
    let long = file_name(&format!("{}.jpeg", "ă".repeat(400)));
    assert!(long.ends_with("ă.jpeg") && long.chars().count() < 130);
}

#[test]
fn the_word_in_the_address_is_random_and_easy_to_type() {
    let word = random_word();
    assert_eq!(word.len(), 14);
    assert_ne!(word, random_word());
    let keys = mirra_core::search_keys(&word, mirra_core::VietnameseInputMode::Telex);
    assert_eq!(keys, word);
}

/// Keeps the page open for a look at it in a browser. The address is printed.
#[test]
#[ignore = "stays open for five minutes"]
fn stays_open_for_a_browser() {
    let page = Page::open("look");
    let picture = page.folder.join("Ảnh mẫu.png");
    std::fs::write(&picture, mirra_window::icon::png(256).unwrap()).unwrap();
    let document = page.folder.join("Báo cáo tháng 12.pdf");
    std::fs::write(&document, vec![1; 3_000_000]).unwrap();
    page.share.offer(&[picture, document]);
    println!("{}", page.address());
    std::thread::sleep(Duration::from_secs(300));
    for file in page.share.view().received {
        println!("{} {}", file.name, file.bytes);
    }
}
