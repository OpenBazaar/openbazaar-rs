//! Unit and integration tests for catalog import and export.

use serde_json::{json, Value};

use crate::catalog_import::{
    convert_image_for_media, html_to_plain_text, is_private_ip, map_category, parse_csv,
    parse_shopify_products_json_pages, validate_remote_url, ImportDefaults,
};
use crate::harness::{open_node, request, MockChain, TempDir};
use crate::http::dispatch;
use crate::media::MAX_MEDIA;
use crate::network::NetworkMode;
use crate::seller_store_tests::{open_store, png, upload};
use crate::{EscrowConfig, Node};

fn seller() -> (TempDir, Node) {
    let dir = TempDir::new();
    let node = open_node(
        &dir.0,
        NetworkMode::Testnet4,
        &MockChain::new(),
        1,
        EscrowConfig::default(),
    );
    open_store(&node);
    node.fix_rates(&[("USD", 100_000.0)]);
    (dir, node)
}

fn raw_get(node: &Node, path: &str) -> (String, String) {
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Ob-Pair: {}\r\n\r\n",
        node.pairing_token()
    );
    let resp = String::from_utf8_lossy(&dispatch(node, req.as_bytes())).to_string();
    let (head, body) = resp.split_once("\r\n\r\n").unwrap();
    (head.lines().next().unwrap().to_string(), body.to_string())
}

const OLD_SHOPIFY_CSV: &str = r#"Handle,Title,Body (HTML),Vendor,Type,Tags,Published,Option1 Name,Option1 Value,Option2 Name,Option2 Value,Variant SKU,Variant Grams,Variant Inventory Qty,Variant Price,Variant Compare At Price,Variant Requires Shipping,Variant Taxable,Variant Barcode,Image Src,Image Position,Gift Card,SEO Title,SEO Description,Variant Image
vintage-hoodie,"Heavyweight, ""Washed"" Hoodie","<p>Super soft fleece.</p>
<script>alert(1)</script><ul><li>100% cotton</li><li>Pre-shrunk</li></ul>",StreetCo,Apparel,"hoodie, streetwear",TRUE,Size,M,Color,Black,HD-M-BLK,650,4,65.00,80.00,TRUE,TRUE,012345678901,https://cdn.shopify.com/s/files/hoodie-main.jpg,1,FALSE,SEO Hoodie,SEO Desc,https://cdn.shopify.com/s/files/hoodie-black.jpg
vintage-hoodie,,,,,,,Size,L,Color,Black,HD-L-BLK,680,2,65.00,80.00,TRUE,TRUE,012345678902,https://cdn.shopify.com/s/files/hoodie-back.jpg,2,FALSE,,,https://cdn.shopify.com/s/files/hoodie-black.jpg
single-mug,Ceramic Mug,"<p>Hand-thrown &amp; glazed.</p>",ClayWorks,Home & Kitchen,mug,TRUE,Title,Default Title,,,MUG-01,350,7,24.50,30.00,TRUE,FALSE,,https://cdn.shopify.com/s/files/mug.jpg,1,FALSE,,,
"#;

const NEW_SHOPIFY_CSV: &str = r#"URL handle,Title,Description,Vendor,Product Category,Tags,Option1 name,Option1 value,Option2 name,Option2 value,SKU,Weight value (grams),Inventory quantity,Price,Compare-at price,Requires shipping,Charge tax,Barcode,Product image URL,Image position,Variant image URL,Gift card,Metafield: custom.grade
charizard-psa10,Charizard Holo PSA 10,"<div><style>.x{color:red}</style><p>Gem Mint slab.<br/>Ships sleeved.</p></div>",Wizards,Toys & Hobbies > Trading Cards,"pokemon, graded",Title,Default Title,,,PKM-001,120,1,450.00,500.00,true,false,999888777,https://cdn.shopify.com/s/files/zard-1.jpg,1,,false,PSA 10
digital-guide,Reseller Playbook PDF,"<p>Instant guide.</p>",OpenBazaar,Books,,Title,Default Title,,,DIG-001,0,99,15.00,,false,false,,https://cdn.shopify.com/s/files/guide.jpg,1,,false,
gift-card-50,Store Gift Card $50,"<p>Gift card.</p>",OpenBazaar,Gift Cards,,Title,Default Title,,,GC-50,0,10,50.00,,false,false,,https://cdn.shopify.com/s/files/gc.jpg,1,,true,
free-sticker,Free Sticker,"<p>Freebie.</p>",OpenBazaar,Other,,Title,Default Title,,,FREE-1,10,50,0.00,,true,false,,https://cdn.shopify.com/s/files/free.jpg,1,,false,
"#;

const INVENTORY_CSV: &str = concat!(
    "Handle,Title,Option1 Name,Option1 Value,Option2 Name,Option2 Value,SKU,Location,Available\n",
    "vintage-hoodie,Heavyweight Hoodie,Size,M,Color,Black,HD-M-BLK,Warehouse A,3\n",
    "vintage-hoodie,Heavyweight Hoodie,Size,M,Color,Black,HD-M-BLK,Warehouse B,5\n",
    "vintage-hoodie,Heavyweight Hoodie,Size,L,Color,Black,HD-L-BLK,Warehouse A,6\n"
);

#[test]
fn parses_old_shopify_csv_multiline_html_and_merges_inventory() {
    let (_dir, node) = seller();
    let body = json!({
        "kind": "shopify",
        "source": "csv:old-fixture",
        "csv": OLD_SHOPIFY_CSV,
        "inventoryCsv": INVENTORY_CSV,
        "defaults": {
            "shipFrom": "United States",
            "currency": "USD",
            "shipping": 500,
            "returnsKind": "days",
            "returnsDays": 30,
            "returnsSellerPays": false
        }
    });
    let (status, preview) = request(&node, "POST", "/store/import/csv", &body.to_string());
    assert!(status.contains("200"), "{status} {preview}");

    let items = preview["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);

    // Multi-variant item with quoted commas, escaped quotes, multiline HTML, stripped <script>
    let hoodie = &items[0];
    assert_eq!(hoodie["handle"], "vintage-hoodie");
    assert_eq!(hoodie["title"], "Heavyweight, \"Washed\" Hoodie");
    let desc = hoodie["description"].as_str().unwrap();
    assert!(desc.contains("Super soft fleece."), "{desc}");
    assert!(desc.contains("- 100% cotton"), "{desc}");
    assert!(!desc.contains("alert(1)"), "script must be stripped: {desc}");
    assert_eq!(hoodie["specifics"]["brand"], "StreetCo");
    assert_eq!(hoodie["variants"].as_array().unwrap().len(), 2);
    // Inventory CSV summed 3 + 5 = 8 for M/Black, and 6 for L/Black => total 14
    assert_eq!(hoodie["variants"][0]["stock"], 8);
    assert_eq!(hoodie["variants"][1]["stock"], 6);
    assert_eq!(hoodie["stock"], 14);
    assert_eq!(hoodie["compareAt"], 8000);
    // Variant image prioritized first!
    assert_eq!(hoodie["imageUrls"][0], "https://cdn.shopify.com/s/files/hoodie-black.jpg");
    // Dropped fields reported
    let dropped: Vec<&str> = hoodie["dropped"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(dropped.contains(&"Product tags"), "{dropped:?}");
    assert!(dropped.contains(&"Barcodes"), "{dropped:?}");
    assert!(dropped.contains(&"Tax settings"), "{dropped:?}");
    assert!(dropped.contains(&"SEO title and description"), "{dropped:?}");

    // Default Title single variant becomes a listing with NO variants
    let mug = &items[1];
    assert_eq!(mug["handle"], "single-mug");
    assert_eq!(mug["variants"].as_array().unwrap().len(), 0);
    assert_eq!(mug["axes"].as_array().unwrap().len(), 0);
    assert_eq!(mug["price"], 2450);
    assert_eq!(mug["compareAt"], 3000);
    assert_eq!(mug["description"], "Hand-thrown & glazed.");
}

#[test]
fn parses_new_shopify_csv_flags_gift_card_zero_price_and_digital() {
    let (_dir, node) = seller();
    let body = json!({
        "kind": "shopify",
        "source": "csv:new-fixture",
        "csv": NEW_SHOPIFY_CSV,
        "defaults": { "shipFrom": "United States", "currency": "USD", "shipping": 400 }
    });
    let (status, preview) = request(&node, "POST", "/store/import/csv", &body.to_string());
    assert!(status.contains("200"), "{status} {preview}");

    let items = preview["items"].as_array().unwrap();
    assert_eq!(items.len(), 4);

    let zard = &items[0];
    assert_eq!(zard["handle"], "charizard-psa10");
    assert!(!zard["description"].as_str().unwrap().contains("color:red"));
    assert_eq!(zard["canPublish"], true);
    let dropped: Vec<&str> = zard["dropped"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(dropped.contains(&"Metafields"), "{dropped:?}");

    // Digital requires confirmation
    let digital = &items[1];
    assert_eq!(digital["kind"], "digital");
    assert_eq!(digital["digitalNeedsConfirmation"], true);
    assert_eq!(digital["canPublish"], false);

    // Gift card flagged
    let gc = &items[2];
    assert_eq!(gc["giftCard"], true);
    assert_eq!(gc["canPublish"], false);
    assert!(gc["errors"].as_array().unwrap().iter().any(|e| e.as_str().unwrap().contains("gift card")));

    // Zero price rejected
    let free = &items[3];
    assert_eq!(free["price"], 0);
    assert_eq!(free["canPublish"], false);
    assert!(free["errors"].as_array().unwrap().iter().any(|e| e.as_str().unwrap().contains("above zero")));
}

#[test]
fn paginated_products_json_imports_and_requires_stock_confirmation() {
    let defaults = ImportDefaults::default();
    let mut page1_products = Vec::new();
    for i in 0..250 {
        page1_products.push(json!({
            "handle": format!("item-{i}"),
            "title": format!("Sneaker #{i}"),
            "body_html": "<p>Deadstock pair.</p>",
            "vendor": "KicksLab",
            "product_type": "Sneakers",
            "tags": ["sneakers"],
            "options": [{ "name": "Size" }],
            "images": [{ "src": "https://cdn.shopify.com/s/files/shoe.jpg" }],
            "variants": [{
                "option1": "10",
                "price": "199.00",
                "compare_at_price": "220.00",
                "sku": format!("SKU-{i}"),
                "grams": 900,
                "requires_shipping": true,
                "available": true
            }]
        }));
    }
    let page2_products = vec![json!({
        "handle": "item-250",
        "title": "Final Sneaker",
        "body_html": "<p>Page 2 item.</p>",
        "vendor": "KicksLab",
        "product_type": "Sneakers",
        "options": [{ "name": "Title" }],
        "images": [{ "src": "https://cdn.shopify.com/s/files/shoe2.jpg" }],
        "variants": [{
            "option1": "Default Title",
            "price": "150.00",
            "sku": "SKU-250",
            "grams": 850,
            "requires_shipping": true,
            "available": true
        }]
    })];

    let mut calls = 0usize;
    let (items, hosts) = parse_shopify_products_json_pages("https://kickslab.example", &defaults, |url| {
        calls += 1;
        if url.contains("page=1") {
            Ok(json!({ "products": page1_products }).to_string().into_bytes())
        } else if url.contains("page=2") {
            Ok(json!({ "products": page2_products }).to_string().into_bytes())
        } else {
            Ok(json!({ "products": [] }).to_string().into_bytes())
        }
    })
    .unwrap();

    assert_eq!(calls, 2);
    assert_eq!(items.len(), 251);
    assert!(hosts.contains(&"kickslab.example".to_string()));
    assert!(hosts.contains(&"cdn.shopify.com".to_string()));
    // Stock must be unknown and unconfirmed — never invented!
    assert!(items[0].stock_unknown);
    assert!(!items[0].stock_confirmed);
    assert_eq!(items[0].stock, 0);
    assert!(items[250].variants.is_empty());
}

#[test]
fn oversized_image_is_converted_and_accepted_by_media() {
    let (_dir, node) = seller();
    // Create a large high-entropy PNG exceeding MAX_MEDIA (2 MiB)
    let w = 1200u32;
    let h = 1200u32;
    let mut img = image::RgbaImage::new(w, h);
    let mut state: u64 = 0x1234_5678_9abc_def0;
    for p in img.pixels_mut() {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let r = (state >> 32) as u8;
        let g = (state >> 40) as u8;
        let b = (state >> 48) as u8;
        *p = image::Rgba([r, g, b, 255]);
    }
    let mut big_png = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut std::io::Cursor::new(&mut big_png), image::ImageFormat::Png)
        .unwrap();
    assert!(big_png.len() > MAX_MEDIA, "fixture PNG must exceed 2 MiB, got {}", big_png.len());

    let converted = convert_image_for_media(&big_png).expect("oversized PNG should convert");
    assert!(converted.len() <= MAX_MEDIA, "converted size {}", converted.len());
    let (hash, content_type) = node.media.put(&converted).expect("converted image must pass Media::put");
    assert_eq!(content_type, "image/jpeg");
    assert!(node.media.get(&hash).is_some());
}

#[test]
fn products_without_images_and_over_limit_variants_and_public_text_are_blocked() {
    let (_dir, node) = seller();

    // Build a product with 17 values for Size (> 16 limit), another with no image, another with email in title
    let mut csv = String::from("Handle,Title,Body (HTML),Option1 Name,Option1 Value,Variant SKU,Variant Inventory Qty,Variant Price,Image Src\n");
    for i in 1..=17 {
        csv.push_str(&format!(
            "huge-sizes,Mega Shoe,Nice shoe,Size,US {i},SH-{i},2,120.00,https://cdn.shopify.com/s/shoe.jpg\n"
        ));
    }
    csv.push_str("no-photo,No Photo Card,Great card,Title,Default Title,NP-1,3,25.00,\n");
    csv.push_str("bad-text,Email me at seller@example.com,Clean desc,Title,Default Title,BT-1,1,10.00,https://cdn.shopify.com/s/x.jpg\n");

    let (status, preview) = request(
        &node,
        "POST",
        "/store/import/csv",
        &json!({
            "kind": "shopify",
            "csv": csv,
            "defaults": { "shipFrom": "United States", "currency": "USD" }
        })
        .to_string(),
    );
    assert!(status.contains("200"), "{status} {preview}");
    let items = preview["items"].as_array().unwrap();

    // Over-limit variants reported
    let huge = &items[0];
    assert_eq!(huge["canPublish"], false);
    assert!(huge["errors"].as_array().unwrap().iter().any(|e| e.as_str().unwrap().contains("17 values (max 16)")));

    // Product without image cannot publish
    let no_photo = &items[1];
    assert_eq!(no_photo["canPublish"], false);
    assert!(no_photo["errors"].as_array().unwrap().iter().any(|e| e.as_str().unwrap().contains("at least one image")));
    let (pub_status, pub_err) = request(
        &node,
        "POST",
        "/store/import/publish-one",
        &json!({ "handle": "no-photo", "consentImageFetch": true }).to_string(),
    );
    assert!(pub_status.contains("400"), "{pub_status} {pub_err}");

    // Private contact info rejected by public_text
    let bad = &items[2];
    assert_eq!(bad["canPublish"], false);
    assert!(bad["errors"].as_array().unwrap().iter().any(|e| e.as_str().unwrap().contains("private contact details")));
}

#[test]
fn private_address_and_non_https_fetches_are_refused() {
    let allowed = vec!["myshop.com".to_string()];
    assert!(validate_remote_url("http://myshop.com/products.json", &allowed, true).is_err());
    assert!(validate_remote_url("https://127.0.0.1/products.json", &allowed, true).is_err());
    assert!(validate_remote_url("https://10.0.0.1/products.json", &allowed, true).is_err());
    assert!(validate_remote_url("https://192.168.1.5/img.jpg", &allowed, true).is_err());
    assert!(validate_remote_url("https://169.254.169.254/latest/meta-data", &allowed, true).is_err());
    assert!(validate_remote_url("https://[::1]/products.json", &allowed, true).is_err());
    assert!(validate_remote_url("https://localhost/products.json", &allowed, true).is_err());
    assert!(validate_remote_url("https://evil.example/img.jpg", &allowed, true).is_err());
    assert!(validate_remote_url("https://user:pass@myshop.com/products.json", &allowed, true).is_err());

    // Allowed store host & Shopify CDN pass (when proxy_configured=true so no real DNS needed in test)
    assert!(validate_remote_url("https://myshop.com/products.json", &allowed, true).is_ok());
    assert!(validate_remote_url("https://cdn.shopify.com/s/files/a.jpg", &allowed, true).is_ok());

    assert!(is_private_ip("100.64.0.1".parse().unwrap()));
    assert!(is_private_ip("fc00::1".parse().unwrap()));
    assert!(!is_private_ip("1.1.1.1".parse().unwrap()));
}

#[test]
fn reimport_creates_no_duplicates_keeps_variant_ids_and_publish_is_resumable() {
    let (dir, node) = seller();
    let (_, img1) = upload(&node, &png(10));
    let (_, img2) = upload(&node, &png(11));
    let h1 = img1["hash"].as_str().unwrap().to_string();
    let h2 = img2["hash"].as_str().unwrap().to_string();

    // Use already-stored SHA-256 hashes as image references so publish works 100% offline
    let csv_v1 = format!(
        "Handle,Title,Body (HTML),Vendor,Type,Option1 Name,Option1 Value,Variant SKU,Variant Inventory Qty,Variant Price,Image Src\n         tee-1,Classic Tee,<p>Cotton tee</p>,BrandA,Apparel,Size,S,TEE-S,5,25.00,{h1}\n         tee-1,,,,,Size,M,TEE-M,8,25.00,{h1}\n         cap-1,Logo Cap,<p>Adjustable cap</p>,BrandA,Apparel,Title,Default Title,CAP-1,4,18.00,{h2}\n"
    );

    let (status, preview) = request(
        &node,
        "POST",
        "/store/import/csv",
        &json!({
            "kind": "shopify",
            "source": "csv:my-store",
            "csv": csv_v1,
            "defaults": { "shipFrom": "United States", "currency": "USD", "shipping": 500 }
        })
        .to_string(),
    );
    assert!(status.contains("200"), "{status} {preview}");
    assert_eq!(preview["items"].as_array().unwrap().len(), 2);

    // Publish ONLY the first item (tee-1), then simulate closing & reopening the node mid-publish!
    let (st1, pub1) = request(
        &node,
        "POST",
        "/store/import/publish-one",
        &json!({ "handle": "tee-1", "consentImageFetch": true }).to_string(),
    );
    assert!(st1.contains("200"), "{st1} {pub1}");
    let listing_id_1 = pub1["listing"]["listingId"].as_str().unwrap().to_string();
    let v_ids_1: Vec<String> = pub1["listing"]["commerce"]["variants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(v_ids_1.len(), 2);
    assert_eq!(pub1["progress"]["published"], 1);
    assert_eq!(pub1["progress"]["pending"], 1);

    // Drop and reopen the node from the same data dir to verify resumable session + encrypted mapping
    drop(node);
    let node = open_node(
        &dir.0,
        NetworkMode::Testnet4,
        &MockChain::new(),
        1,
        EscrowConfig::default(),
    );
    node.fix_rates(&[("USD", 100_000.0)]);

    let (sess_st, sess) = request(&node, "GET", "/store/import/session", "");
    assert!(sess_st.contains("200"), "{sess_st} {sess}");
    assert_eq!(sess["session"]["progress"]["published"], 1);
    assert_eq!(sess["session"]["progress"]["pending"], 1);

    // Resume publishing the second item (cap-1)
    let (st2, pub2) = request(
        &node,
        "POST",
        "/store/import/publish-one",
        &json!({ "handle": "cap-1", "consentImageFetch": true }).to_string(),
    );
    assert!(st2.contains("200"), "{st2} {pub2}");
    assert_eq!(pub2["progress"]["published"], 2);
    assert_eq!(pub2["progress"]["pending"], 0);

    let count_before = node.own_listings().entries.len();

    // Now RE-IMPORT with an updated price on tee-1 and unchanged cap-1
    let csv_v2 = format!(
        "Handle,Title,Body (HTML),Vendor,Type,Option1 Name,Option1 Value,Variant SKU,Variant Inventory Qty,Variant Price,Image Src\n         tee-1,Classic Tee,<p>Cotton tee</p>,BrandA,Apparel,Size,S,TEE-S,5,29.00,{h1}\n         tee-1,,,,,Size,M,TEE-M,8,29.00,{h1}\n         cap-1,Logo Cap,<p>Adjustable cap</p>,BrandA,Apparel,Title,Default Title,CAP-1,4,18.00,{h2}\n"
    );
    let (re_st, re_prev) = request(
        &node,
        "POST",
        "/store/import/csv",
        &json!({
            "kind": "shopify",
            "source": "csv:my-store",
            "csv": csv_v2,
            "defaults": { "shipFrom": "United States", "currency": "USD", "shipping": 500 }
        })
        .to_string(),
    );
    assert!(re_st.contains("200"), "{re_st} {re_prev}");
    assert_eq!(re_prev["items"][0]["diffKind"], "updated");
    assert_eq!(re_prev["items"][1]["diffKind"], "unchanged");
    assert_eq!(re_prev["items"][1]["selected"], false);

    // Re-publish tee-1: must update in place, keep listingId AND keep both variantIds!
    let (up_st, up_pub) = request(
        &node,
        "POST",
        "/store/import/publish-one",
        &json!({ "handle": "tee-1", "consentImageFetch": true }).to_string(),
    );
    assert!(up_st.contains("200"), "{up_st} {up_pub}");
    assert_eq!(up_pub["listing"]["listingId"].as_str().unwrap(), listing_id_1);
    let v_ids_2: Vec<String> = up_pub["listing"]["commerce"]["variants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(v_ids_1, v_ids_2, "re-import must preserve variant IDs");
    assert_eq!(node.own_listings().entries.len(), count_before, "re-import must not create duplicates");

    // Verify CSV export includes the listings and variants
    let (exp_st, csv_out) = raw_get(&node, "/store/export/csv");
    assert!(exp_st.contains("200"), "{exp_st}");
    let rows = parse_csv(&csv_out);
    assert!(rows.len() >= 4, "header + 2 variant rows + cap + open_store mug: {}", rows.len());
    assert!(csv_out.contains("Classic Tee"));
    assert!(csv_out.contains("TEE-S"));
    assert!(csv_out.contains("29.00"));
}

#[test]
fn generic_csv_importer_handles_tcgplayer_export() {
    let (_dir, node) = seller();
    let tcg_csv = concat!(
        "TCGplayer Id,Product Line,Set Name,Product Name,Condition,Add to Quantity,TCG Marketplace Price\n",
        "12345,One Piece Card Game,OP-05,Monkey D. Luffy Alt Art,Near Mint,2,185.50\n"
    );
    let (h_st, detected) = request(
        &node,
        "POST",
        "/store/import/headers",
        &json!({ "csv": tcg_csv }).to_string(),
    );
    assert!(h_st.contains("200"), "{h_st} {detected}");
    assert_eq!(detected["format"], "tcgplayer");

    let (p_st, prev) = request(
        &node,
        "POST",
        "/store/import/csv",
        &json!({
            "kind": "generic",
            "source": "csv:tcgplayer",
            "csv": tcg_csv,
            "mapping": detected["suggestedMapping"],
            "defaults": { "shipFrom": "United States", "currency": "USD" }
        })
        .to_string(),
    );
    assert!(p_st.contains("200"), "{p_st} {prev}");
    let item = &prev["items"][0];
    assert_eq!(item["title"], "Monkey D. Luffy Alt Art");
    assert_eq!(item["price"], 18550);
    assert_eq!(item["stock"], 2);
    assert_eq!(item["condition"], "like-new");
}

#[test]
fn html_strip_handles_scripts_styles_and_entities() {
    let out = html_to_plain_text("<style>body{}</style><p>Hello &amp; <b>world</b></p><script>bad()</script><ul><li>One</li><li>Two</li></ul>");
    assert_eq!(out, "Hello & world\n- One\n- Two");
}


#[test]
fn imported_categories_use_the_signed_taxonomy() {
    let map = |raw: &str| map_category(raw, "Other", 15).1;
    assert_eq!(map("Toys & Hobbies > Trading Cards"), 2);
    assert_eq!(map("Toys"), 6);
    assert_eq!(map("Sneakers"), 3);
    assert_eq!(map("Books"), 1);
    assert_eq!(map("Art"), 2);
    assert_eq!(map("Sports"), 7);
    assert_eq!(map("Beauty"), 8);
    assert_eq!(map("Jewelry"), 9);
    assert_eq!(map("Clothing and shoes"), 3);
    assert_eq!(map("Unknown"), 15);
}
