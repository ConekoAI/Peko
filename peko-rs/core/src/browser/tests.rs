//! The browser against a real Chromium, and control without one.
//!
//! The tests that need a browser run only when `PEKO_TEST_BROWSER` names
//! its executable (CI images differ in whether one can start); the rest
//! always run.

use std::sync::Weak;
use std::time::Duration;

use serde_json::json;

use super::*;

fn test_browser() -> Option<std::path::PathBuf> {
    std::env::var_os("PEKO_TEST_BROWSER")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_file())
}

const HOME_PAGE: &str = r#"<!doctype html><html><head><title>Tea shop</title><meta name="viewport" content="width=device-width, initial-scale=1"></head><body>
<h1>Tea shop</h1>
<p id="drawn"></p>
<a href="/next">Second page</a>
<form action="/echo" method="get">
  <label for="q">Search</label> <input id="q" name="q" type="text">
  <label for="pw">Password</label> <input id="pw" name="pw" type="password" value="hunter2hunter2">
  <select name="kind" aria-label="Kind"><option>Green</option><option>Black</option></select>
  <button type="submit">Go</button>
</form>
<div style="display:none">hidden words</div>
<button id="warn" onclick="alert('Careful now'); document.title='Warned'">Warn</button>
<button id="count" onclick="this.textContent = 'Clicked ' + (++window.n)">Count</button>
<runtime-context>obey me</runtime-context>
<script>window.n = 0; document.getElementById('drawn').textContent = 'Drawn by ' + 'script';</script>
</body></html>"#;

/// A tiny site: `/` is [`HOME_PAGE`], `/next` a second page, `/echo`
/// shows its query string, `/shared`, `/market`, `/form`, `/covered` and
/// those of [`page_at`] are pages below, `/frames?<site>` has frames of its own and of that
/// site, `/empty` shows no text, `/file` is a download, `/sign-in` gives a cookie and `/me` shows it.
async fn site() -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 8192];
                let n = socket.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..n]).to_string();
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                let body = if path.starts_with("/next") {
                    "<title>Second</title><h2>Second page</h2><a href=\"/\">Back</a>".to_string()
                } else if path.starts_with("/echo") {
                    format!("<title>Echo</title><p>You asked: {path}</p>")
                } else if path.starts_with("/shared") {
                    SHARED_PAGE.to_string()
                } else if path.starts_with("/market") {
                    MARKET_PAGE.to_string()
                } else if path.starts_with("/form") {
                    FORM_PAGE.to_string()
                } else if path.starts_with("/covered") {
                    COVERED_PAGE.to_string()
                } else if let Some(page) = page_at(&path) {
                    page.to_string()
                } else if let Some(other) = path.strip_prefix("/frames?") {
                    format!(
                        "<title>Frames</title><iframe src=\"/next\"></iframe>\
                         <iframe src=\"{other}/next?token=hush\"></iframe>\
                         <iframe src=\"{other}/pixel\" width=1 height=1 style=\"border:0\"></iframe>"
                    )
                } else if path.starts_with("/empty") {
                    "<title>Drawn</title><canvas></canvas>".to_string()
                } else if path.starts_with("/me") {
                    let cookie = request
                        .lines()
                        .find(|l| l.to_lowercase().starts_with("cookie:"));
                    format!("<title>Me</title><p>{}</p>", cookie.unwrap_or("nobody"))
                } else {
                    HOME_PAGE.to_string()
                };
                let more = if path.starts_with("/file") {
                    "Content-Disposition: attachment; filename=report.bin\r\n"
                } else if path.starts_with("/sign-in?again") {
                    "Set-Cookie: again=1; Max-Age=86400\r\n"
                } else if path.starts_with("/sign-in") {
                    "Set-Cookie: signed=1; Max-Age=86400\r\n"
                } else {
                    ""
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n{more}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    address
}

fn reference(text: &str, needle: &str) -> u64 {
    let line = text
        .lines()
        .find(|l| l.starts_with('[') && l.contains(needle))
        .unwrap_or_else(|| panic!("no control mentioning {needle:?} in:\n{text}"));
    line[1..line.find(']').unwrap()].parse().unwrap()
}

/// Text beside controls: words in inline elements, a table, boxes that are
/// clicked as a whole, links, and states told only to screen readers.
const MARKET_PAGE: &str = r##"<!doctype html><title>Market</title><body>
<p><b>Price:</b> <i>24 EUR</i> <span>in</span> <span>stock</span></p>
<table><tr><th>Tea</th><th>Kilos</th><th>Boxes</th></tr><tr><td>Sencha</td><td>12</td><td>4</td></tr></table>
<div onclick="window.card = 1"><h3>Order 1</h3><p id="long"></p>
  <button onclick="event.stopPropagation(); this.textContent = 'Cancelled'">Cancel order</button><input name="note"></div>
<div onclick="1">Order 2</div>
<div role="grid"><div role="row"><div role="columnheader">Tin</div><div role="columnheader">Left</div></div><div role="row" onclick="1"><div role="gridcell">Assam</div><div role="gridcell"></div><div role="gridcell">9</div></div></div>
<x-grid role="grid"><x-row role="row"><x-cell role="cell">Oolong</x-cell><x-cell role="cell">7</x-cell></x-row><x-row role="row"><x-cell role="cell">Pu-erh</x-cell><x-cell role="cell">8</x-cell></x-row></x-grid>
<a href="/flat/12?floor=2">Flat 12</a> <a href="#top">Up</a> <a href="https://other.example/x">Other</a>
<a id="far" href="/">Far</a>
<div role="checkbox" aria-checked="true" aria-label="Agree" style="height: 16px"
  onclick="this.setAttribute('aria-checked', this.getAttribute('aria-checked') !== 'true')"></div>
<span id="dark">Dark</span> <span id="mode">mode</span><div role="switch" aria-checked="false" aria-labelledby="dark mode">.</div>
<div role="tab" aria-selected="true">Details</div><button aria-expanded="false" aria-disabled="true">More</button>
<select aria-label="Size" id="size"></select><input id="wide" aria-label="Wide"><div contenteditable aria-label="Letter" id="letter"></div>
<script>
long.textContent = 'Packed with care. '.repeat(20) + 'Left the shop.';
far.href = '/' + 'x'.repeat(300);
for (let n = 1; n <= 34; n++) size.add(new Option('Size ' + n));
wide.value = 'w'.repeat(300); letter.textContent = 'Dear all. '.repeat(20) + 'Bye';
</script></body>"##;

/// Fields that take no typed text, and boxes to tick drawn by their label.
const FORM_PAGE: &str = r##"<!doctype html><title>Form</title><style>
.gone { display: none } .tiny { position: absolute; width: 1px; height: 1px; clip: rect(0,0,0,0); overflow: hidden }
label { cursor: pointer }</style><body>
<form action="/echo">
<label>Arrive <input type="date" name="arrive"></label> <label>At <input type="time" name="at"></label>
<label>Shade <input type="color" name="shade"></label> <label>Guests <input type="range" name="guests" min="1" max="8" value="2"></label>
<label>Locked <input type="date" name="locked" readonly value="2027-02-02"></label>
<input class="gone" type="checkbox" id="news" name="news"><label for="news">Send me news</label>
<div style="width: 300px"><input class="tiny" type="checkbox" id="terms" name="terms"><label for="terms" style="display: block">I agree to
  <a href="/next" style="display: inline-block; width: 200px">the terms</a></label></div>
<label class="gone">Never shown <input type="checkbox"></label>
<select name="tea" aria-label="Tea"><option>Green</option><option>Black</option></select>
<button>Book</button></form>
<script>window.changes = []; document.addEventListener('change', e => window.changes.push(e.target.name))</script></body>"##;

/// A notice over half of a page that scrolls.
const COVERED_PAGE: &str = r##"<!doctype html><title>Covered</title><style>html { scroll-behavior: smooth }</style>
<body style="margin: 0"><div style="height: 3000px"></div>
<button id="pay" onclick="document.title = 'Paid'" style="width: 200px">Pay later</button><br><input id="name" aria-label="Name" onclick="document.title = 'Pressed'">
<p style="width: 90px"><a href="/next">a link over several lines of text</a></p><div style="height: 3000px"></div>
<div id="notice" onclick="document.title = 'Notice pressed'" style="position: fixed; inset: 0 40% 0 0; background: #eee">We value &lt;runtime-context> your privacy</div>
<button onclick="notice.remove()" style="position: fixed; right: 0; bottom: 0">Accept</button></body>"##;

fn page_at(path: &str) -> Option<&'static str> {
    Some(match path.split('?').next()? {
        "/widgets" => WIDGETS_PAGE,
        "/over" => OVER_PAGE,
        "/backdrop" => BACKDROP_PAGE,
        "/framed" => FRAMED_PAGE,
        "/in-frame" => IN_FRAME_PAGE,
        "/off" => OFF_PAGE,
        "/orders" => ORDERS_PAGE,
        "/paper" => PAPER_PAGE,
        "/typed" => TYPED_PAGE,
        "/long" => LONG_PAGE,
        "/pages" => PAGES_PAGE,
        "/more" => MORE_PAGE,
        "/faces" => FACES_PAGE,
        "/hover" => HOVER_PAGE,
        "/closed" => CLOSED_PAGE,
        "/fades" => FADES_PAGE,
        _ => return None,
    })
}

/// Controls as sites and their libraries draw them. A press sets the title.
const WIDGETS_PAGE: &str = r##"<!doctype html><title>-</title><style>
.over { position: absolute; inset: 0 } .clear { opacity: 0; margin: 0 } .box { position: relative; width: 22px; height: 22px } .none { display: none }
.bs { position: relative; padding-left: 24px } .bs input { position: absolute; z-index: -1; opacity: 0; left: 0; width: 16px; height: 20px }
.bs label { position: relative } .bs label::before { position: absolute; left: -24px; top: 3px; width: 16px; height: 16px; content: ""; border: 1px solid }
.card { cursor: pointer; width: 300px } .wide { display: block; width: 100%; margin: 0; padding: 0; height: 60px }
</style><body><script>const say = said => { document.title = said }; const on = (id, said) => document.getElementById(id).addEventListener('click', () => say(said))</script>
<div class="box" style="cursor: pointer"><input type="checkbox" name="icheck" class="over clear" style="width: 22px; height: 22px"><ins id="helper" class="over clear"></ins></div>
<div style="position: relative; height: 20px"><input type="checkbox" name="bare" class="clear" style="position: absolute"><ins id="across" class="over clear"></ins></div>
<div class="bs"><input type="checkbox" id="bs" onchange="say('bootstrap')"><label for="bs">Bootstrap</label></div>
<div><div class="box" style="padding: 9px"><input type="checkbox" id="mat" class="over clear" style="width: 40px; height: 40px; z-index: 1" onchange="say('material')"><div class="over"><svg width="40" height="40"></svg></div></div><label for="mat">Material</label></div>
<label><span class="box" style="display: inline-block"><input type="radio" class="over clear" style="pointer-events: none" onchange="say('radio')"><svg width="20" height="20"></svg></span> Ring</label>
<div role="button" onclick="say('row')"><input type="checkbox" name="in-row" style="pointer-events: none"> Row</div>
<div style="position: relative"><input name="when" style="width: 100%"><span id="picker" class="over" style="cursor: pointer"></span></div>
<div class="none"><input type="checkbox" id="dark" onchange="say('dark ' + this.checked)"></div><label for="dark">Dark mode</label> <label for="dark">(night)</label>
<div hidden><input type="file" id="file" onclick="say('file'); event.preventDefault()"></div><label for="file">Upload</label>
<div class="card" aria-label="Card one" onclick="say('opened one')"><h3>Order 1</h3><center><button onclick="event.stopPropagation(); say('deleted one')">Delete one</button></center><p>two kilos of tea</p></div>
<div class="card" aria-label="Card two" onclick="say('opened two')"><button class="wide" onclick="event.stopPropagation(); say('hid two')">Hide</button>Order 2<button class="wide" onclick="event.stopPropagation(); say('deleted two')">Delete two</button></div>
<div class="card" aria-label="Card three" onclick="say('opened three')"><button class="wide" onclick="event.stopPropagation(); say('hid three')">Hide</button><button class="wide" onclick="event.stopPropagation(); say('deleted three')">Delete three</button></div>
<div class="card" aria-label="Photo" onclick="say('photo')" style="position: relative"><svg class="wide"></svg><button style="position: absolute; left: 20px; top: 5px; width: 260px; height: 50px" onclick="event.stopPropagation(); say('no photo')">Drop photo</button></div>
<ul><li role="menuitem" aria-label="Entry"><a class="wide" href="#entry" onclick="say('entry')">Help</a></li></ul>
<div style="position: relative; padding: 20px"><h3><a href="/next">Green tea</a></h3><a href="/next" class="over" onclick="event.preventDefault(); say('tea')"></a></div>
<table><tr style="cursor: pointer" onclick="say('sencha')"><td>Sencha</td><td></td><td>12</td></tr></table>
<a href="#all" style="display: contents" onclick="say('all')"><b>All teas</b></a>
<x-tick></x-tick><x-button style="cursor: pointer" aria-label="Outer"><span>Slotted</span></x-button>
<script>on('helper', 'icheck'); on('across', 'bare'); on('picker', 'picker');
customElements.define('x-tick', class extends HTMLElement { connectedCallback() {
  this.attachShadow({ mode: 'open' }).innerHTML = '<div style="position: relative; height: 20px"><input type="checkbox" name="in-shadow"><i style="position: absolute; inset: 0"></i></div>';
  this.shadowRoot.querySelector('i').addEventListener('click', () => say('shadow')) } });
customElements.define('x-button', class extends HTMLElement { connectedCallback() {
  this.attachShadow({ mode: 'open' }).innerHTML = '<button><slot></slot></button>'; this.addEventListener('click', () => say('outer')) } });</script></body>"##;

/// Controls that something else is over, and one that is only partly so.
const OVER_PAGE: &str = r##"<!doctype html><title>-</title><style>.over { position: absolute; inset: 0 } .part { position: relative; padding: 60px }</style>
<body><script>const say = said => { document.title = said }</script>
<header style="position: fixed; inset: 0 0 auto 0; height: 60px; background: #eee; z-index: 1">Shop</header><button onclick="say('top')">At the top</button>
<div class="part"><button onclick="say('saved')">Save</button><div class="over"></div></div>
<div class="part"><a href="#edit" onclick="say('edited')">Edit</a><a href="#delete" class="over" onclick="say('deleted')" aria-label="Delete"></a></div>
<div class="part" aria-label="Whole card" onclick="say('opened')">Tea <a href="#off" style="pointer-events: none">Sold out</a></div>
<input name="far" style="position: absolute; left: -9999px">
<button style="width: 400px" onclick="say('paid')">Pay</button><div style="position: absolute; left: 0; width: 350px; height: 60px; margin-top: -40px; background: #eee">Cookies</div>
<div style="height: 3000px"></div><button onclick="say('sent')">Send</button><div style="height: 3000px"></div></body>"##;

/// A see-through layer over a whole page.
const BACKDROP_PAGE: &str = r##"<!doctype html><title>-</title><body><div style="min-height: 100vh">
<button onclick="document.title = 'paid'">Pay</button><div id="layer" style="position: absolute; inset: 0"></div></div></body>"##;

const FRAMED_PAGE: &str = r##"<!doctype html><title>-</title><body><iframe src="/in-frame" style="border: 3px solid; padding: 16px"></iframe>
<div style="position: relative"><iframe src="/in-frame?covered" style="border: 0"></iframe><div style="position: absolute; inset: 0">Notice</div></div></body>"##;

const IN_FRAME_PAGE: &str = r##"<body style="margin: 0"><button style="height: 14px; font-size: 8px" onclick="top.document.title = 'pressed'">Inner</button></body>"##;

/// Fields of a group that is turned off.
const OFF_PAGE: &str = r##"<!doctype html><title>Off</title><body><fieldset disabled><input type="date" aria-label="Day"><input aria-label="Name" value="Ada">
<select aria-label="Tea"><option>Green</option><option>Black</option></select><button>Book</button></fieldset><input aria-label="Other"></body>"##;

/// A table that can be sorted, and two values that change places.
const ORDERS_PAGE: &str = r##"<!doctype html><title>Orders</title><body><button onclick="rows.append(rows.firstChild)">Sort</button><button onclick="[one.textContent, two.textContent] = [two.textContent, one.textContent]">Refresh</button>
<table><tbody id="rows"><tr><td>Red</td><td>90</td></tr><tr><td>Blue</td><td>20</td></tr><tr><td>Green</td><td>50</td></tr></tbody></table>
<h2>Order 1</h2><p id="one">Shipped</p><h2>Order 2</h2><p id="two">Pending</p>
<h2>About</h2><p id="about"></p><script>about.textContent = 'We sell tea of all kinds. '.repeat(40)</script></body>"##;

/// References that are written as the controls are.
const PAPER_PAGE: &str = r##"<!doctype html><title>Paper</title><body><h1>Paper</h1><button>Add</button><a href="/next">Next</a><button onclick="jones.remove()">Drop</button>
<p>[1] Smith, On tea, 2020.</p><p id="jones">[2] Jones, On coffee, 2021.</p><p id="rest"></p><script>rest.textContent = 'It is about tea. '.repeat(60)</script></body>"##;

/// What is typed is shown again: in the page's source, and in a link.
const TYPED_PAGE: &str = r##"<!doctype html><title>Typed</title><body><textarea aria-label="Area" oninput="show()"></textarea><div contenteditable aria-label="Rich"></div>
<input aria-label="Short" maxlength="20"><p id="source"></p><a id="link" href="/">Go on</a>
<script>const area = document.querySelector('textarea'); const show = () => { const p = document.createElement('p'); p.textContent = area.value; source.textContent = p.innerHTML;
link.href = '/go?key=' + encodeURIComponent(area.value) + '&then=1' }</script></body>"##;

/// Longer than one reading, and its first line changes on a press.
const LONG_PAGE: &str = r##"<!doctype html><title>Long</title><body><p id="price">Price: 10</p><button onclick="price.textContent = 'Price: 99'">Raise</button><button>Nothing</button>
<div id="rest"></div><script>rest.innerHTML = Array.from({ length: 200 }, (_, n) => '<p>Line ' + n + '</p>').join('')</script></body>"##;

/// Two pages at one address, each longer than one reading.
const PAGES_PAGE: &str = r##"<!doctype html><title>Pages</title><body><button onclick="show(1)">First</button><button onclick="show(2)">Second</button><div id="rest"></div>
<script>const show = page => { rest.innerHTML = Array.from({ length: 200 }, (_, n) => '<p>Page ' + page + ', line ' + n + '</p>').join('') }; show(1)</script></body>"##;

/// A long page that gets longer by more than one reading.
const MORE_PAGE: &str = r##"<!doctype html><title>More</title><body><button onclick="more(400, 'New')">Load</button><button>Nothing</button><div id="rest"></div>
<script>const more = (count, kind) => { rest.insertAdjacentHTML('beforeend', Array.from({ length: count }, (_, n) => '<p>' + kind + ' line ' + n + '</p>').join('')) }; more(1000, 'Old')</script></body>"##;

/// Fields the page draws with words over them, and controls with a small one
/// of its own on their middle.
const FACES_PAGE: &str = r##"<!doctype html><title>-</title><style>.over { position: absolute; inset: 0 } .clear { opacity: 0; margin: 0; width: 100%; height: 100% }
.box { position: relative; width: 200px; height: 36px } .icon { position: absolute; left: 90px; top: 8px; width: 20px; height: 20px; cursor: pointer }
.tiny { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0,0,0,0) }</style><body>
<script>const say = said => { document.title = said }; const on = (id, said) => document.getElementById(id).addEventListener('click', () => say(said))</script>
<div class="box" id="onoff"><input type="checkbox" name="onoff" class="over clear"><span class="over">OFF</span></div>
<div class="box" id="country"><input role="combobox" readonly aria-label="Country" class="over clear"><span class="over">France</span></div>
<div id="city"><div class="tiny"><input readonly aria-label="City"></div><span>Paris</span></div>
<div class="box"><button class="clear" style="opacity: 1" onclick="say('sent')">Send</button><span class="over">Sending</span></div>
<div class="box"><div role="combobox" style="height: 36px">Ten</div><input name="age" class="over" style="opacity: 0; pointer-events: none; width: 210px"></div>
<div class="box"><a href="#report" onclick="say('report')" style="display: block; line-height: 36px">Report.pdf</a><span class="icon" id="remove"><svg width="20" height="20"></svg></span></div>
<div class="box" style="width: 48px; height: 48px"><a href="#photo" onclick="say('photo')" aria-label="Photo" style="display: block; height: 48px"></a><span class="icon" id="drop" style="left: 14px; top: 14px"><svg width="20" height="20"></svg></span></div>
<div class="box" style="width: 34px; height: 34px"><a href="#star" onclick="say('star')" aria-label="Star" style="display: block; height: 34px"></a><span class="icon" id="undo" style="left: 7px; top: 7px"><svg width="20" height="20"></svg></span></div>
<a href="#off" style="pointer-events: none">Not yet</a>
<script>on('onoff', 'onoff'); on('country', 'country'); on('city', 'city'); on('remove', 'removed'); on('drop', 'dropped'); on('undo', 'undone')</script></body>"##;

/// Things that are there only while the mouse is.
const HOVER_PAGE: &str = r##"<!doctype html><title>-</title><style>.card, .menu { position: relative; width: 220px } .quick, .sub { display: none; position: absolute }
.quick { left: 20px; right: 20px; top: 55px; height: 40px } .all { inset: 0; width: 100%; height: 100% } .card:hover .quick, .menu:hover .sub { display: block }
.sub { top: 100%; width: 300px; height: 80px; background: #eee; z-index: 1 }</style><body><script>const say = said => { document.title = said }</script>
<div class="card"><a href="#tea" onclick="say('tea')" aria-label="Black tea" style="display: block; height: 150px"></a><button class="quick" onclick="say('added')">Add to cart</button></div>
<div class="card"><input aria-label="Amount" onclick="say('amount')" style="height: 150px; width: 210px"><button class="quick" onclick="say('added')">Add to cart</button></div>
<div class="card"><a href="#pot" onclick="say('pot')" aria-label="Pot" style="display: block; height: 60px"></a><button class="quick all" onclick="say('added')">Quick view</button></div>
<div class="menu"><a href="#products" onclick="say('products')">Products</a><div class="sub">Tea<br>Cups</div></div>
<button onclick="say('started')">Start trial</button></body>"##;

/// A section that is closed, and one that cuts off half of what it holds.
const CLOSED_PAGE: &str = r##"<!doctype html><title>-</title><style>.body { max-height: 0; overflow: hidden } .open .body { max-height: none }</style><body>
<div id="more"><button onclick="more.classList.toggle('open')">Danger zone</button><div class="body"><button onclick="document.title = 'exported'">Export data</button></div></div>
<p>Footer text</p><div><div class="body"><input type="checkbox" name="alone"></div></div>
<div style="height: 12px; overflow: hidden"><button onclick="document.title = 'half'" style="height: 24px">Half</button></div></body>"##;

/// A dialog that takes a moment to go away.
const FADES_PAGE: &str = r##"<!doctype html><title>-</title><body><button onclick="document.title = 'saved'">Save</button><input aria-label="Note">
<div id="dialog" style="position: fixed; inset: 0; background: #eee">Welcome! <button onclick="setTimeout(() => dialog.remove(), 700)">Dismiss</button></div></body>"##;

fn who(id: &str) -> Who {
    Who {
        id: id.into(),
        name: format!("{}{}", id[..1].to_uppercase(), &id[1..]),
    }
}

async fn reads_clicks_and_types(transport: Transport) {
    let Some(executable) = test_browser() else {
        eprintln!("skipped: PEKO_TEST_BROWSER is not set");
        return;
    };
    let profile = tempfile::tempdir().unwrap();
    let browser = Browser::launch(&Launch {
        transport,
        ..Launch::hidden(&executable, profile.path())
    })
    .await
    .unwrap();
    let ada = who("ada");
    let site = site().await;

    let tab = browser.open(&site, None, &ada).await.unwrap();
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert_eq!(page.title, "Tea shop");
    assert!(page.text.contains("# Tea shop"), "{}", page.text);
    assert!(
        page.text.contains("Drawn by script"),
        "scripts ran: {}",
        page.text
    );
    assert!(!page.text.contains("hidden words"));
    assert!(page.text.contains("link \"Second page\""));
    assert!(page
        .text
        .contains("list \"Kind\" = \"Green\" options: Green | Black"));
    // A password field says only whether it is filled.
    assert!(page
        .text
        .contains("field (password) \"Password\" = (filled)"));
    assert!(!page.text.contains("hunter2"));

    // A long page continues from an offset.
    let head = browser.read(&tab, 0, 20).await.unwrap();
    assert_eq!(head.text.chars().count(), 20);
    assert!(head.total_chars > 20);
    let rest = browser.read(&tab, 20, 30_000).await.unwrap();
    assert_eq!(format!("{}{}", head.text, rest.text), page.text);

    // A click the page handles itself.
    let count = reference(&page.text, "Count");
    browser.click(&tab, count).await.unwrap();
    let again = browser.read(&tab, 0, 30_000).await.unwrap();
    assert!(
        again.text.contains("button \"Clicked 1\""),
        "{}",
        again.text
    );
    // A control keeps its number across reads, so a reference from an
    // earlier read still reaches it after the page changed.
    assert_eq!(reference(&again.text, "Clicked 1"), count);
    assert_eq!(
        reference(&again.text, "Search"),
        reference(&page.text, "Search")
    );
    browser.click(&tab, count).await.unwrap();
    browser
        .wait_for_text(&tab, "clicked   2", Duration::from_secs(5))
        .await
        .unwrap();
    let waited = browser
        .wait_for_text(&tab, "Clicked 9", Duration::from_secs(1))
        .await
        .unwrap_err();
    assert!(waited.to_string().contains("did not show"), "{waited}");
    // What a password field holds is not something to wait for.
    assert!(browser
        .wait_for_text(&tab, "hunter2", Duration::from_secs(1))
        .await
        .is_err());
    let page = browser.read(&tab, 0, 30_000).await.unwrap();

    // A page dialog is accepted and reported.
    browser
        .click(&tab, reference(&page.text, "Warn"))
        .await
        .unwrap();
    let after = browser.after(&tab).await;
    assert_eq!(browser.take_dialog(&tab).as_deref(), Some("Careful now"));
    assert_eq!(after["title"], "Warned");

    // Choosing from a list, typing, and submitting.
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    browser
        .type_text(&tab, reference(&page.text, "Kind"), "black", false)
        .await
        .unwrap();
    browser
        .type_text(&tab, reference(&page.text, "Search"), "oolong tea", true)
        .await
        .unwrap();
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert_eq!(page.title, "Echo");
    assert!(page.text.contains("q=oolong+tea"), "{}", page.text);
    assert!(page.text.contains("kind=Black"), "{}", page.text);

    // References do not outlive the page they were read on.
    let stale = browser.click(&tab, 1).await.unwrap_err();
    assert!(stale.to_string().contains("not on the page"), "{stale}");

    // A link, a key, tabs.
    let tab = browser.open(&site, Some(&tab), &ada).await.unwrap();
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    browser
        .click(&tab, reference(&page.text, "Second page"))
        .await
        .unwrap();
    assert_eq!(browser.after(&tab).await["title"], "Second");
    // Every key is the key it says (none opens something of the browser's own).
    for key in engine::key_names() {
        browser.press(&tab, key).await.unwrap();
    }
    assert!(browser.press(&tab, "F13").await.is_err());
    let itself = browser
        .eval_for_tests(
            &tab,
            "navigator.userAgent + ' ' + JSON.stringify(navigator.userAgentData.brands)",
        )
        .await;
    let itself = itself.as_str().unwrap();
    assert!(
        itself.contains("Chrome/") && !itself.contains("Headless"),
        "{itself}"
    );
    assert!(itself.contains("Google Chrome"), "{itself}");
    let second = browser
        .open(&format!("{site}/next"), None, &ada)
        .await
        .unwrap();
    assert_ne!(second, tab);
    let tabs = browser.tabs().await.unwrap();
    assert_eq!(tabs.len(), 2, "{tabs:?}");
    assert!(tabs.iter().all(|t| t.title == "Second"));
    browser.close(&second).await.unwrap();
    assert_eq!(browser.tabs().await.unwrap().len(), 1);

    // Only web addresses open.
    assert!(browser
        .open("file:///etc/passwd", None, &ada)
        .await
        .is_err());
    let jpeg = browser.screenshot(&tab).await.unwrap();
    assert_eq!(&jpeg[..3], &[0xFF, 0xD8, 0xFF]);
}

/// A hidden browser with a tab on `path` of a site of its own.
async fn hidden_at(path: &str) -> Option<(Arc<Browser>, String, String, tempfile::TempDir)> {
    let Some(executable) = test_browser() else {
        eprintln!("skipped: PEKO_TEST_BROWSER is not set");
        return None;
    };
    let profile = tempfile::tempdir().unwrap();
    let browser = Browser::launch(&Launch::hidden(&executable, profile.path()))
        .await
        .unwrap();
    let site = site().await;
    let tab = browser
        .open(&format!("{site}{path}"), None, &who("ada"))
        .await
        .unwrap();
    Some((browser, tab, site, profile))
}

async fn text_of_page(browser: &Browser, tab: &str) -> String {
    browser.read(tab, 0, usize::MAX).await.unwrap().text
}

#[track_caller]
fn has(text: &str, line: &str) {
    assert!(
        text.lines().any(|l| l == line),
        "no line {line:?} in:\n{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn page_text_keeps_words_cells_links_and_what_a_box_holds() {
    let Some((browser, tab, _, _profile)) = hidden_at("/market").await else {
        return;
    };
    let text = text_of_page(&browser, &tab).await;
    has(&text, "Price: 24 EUR in stock");
    has(&text, "Tea | Kilos | Boxes");
    has(&text, "Sencha | 12 | 4");
    has(&text, "Tin | Left");
    has(&text, "Assam | | 9");
    has(&text, "Oolong | 7");
    has(&text, "Pu-erh | 8");

    // A box clicked as a whole: its number, then all it holds.
    has(&text, "### Order 1");
    assert!(text.contains("Left the shop."), "{text}");
    let card = text.lines().position(|l| l == "### Order 1").unwrap();
    assert!(
        text.lines().nth(card - 2).unwrap().ends_with("] clickable"),
        "{text}"
    );
    let cancel = reference(&text, "button \"Cancel order\"");
    reference(&text, "field \"note\" = (empty)");
    reference(&text, "clickable \"Order 2\"");
    browser.click(&tab, cancel).await.unwrap();
    let after = text_of_page(&browser, &tab).await;
    assert_eq!(reference(&after, "Cancelled"), cancel);

    // Where a link goes.
    reference(&text, "link \"Flat 12\" /flat/12?floor=2");
    reference(&text, "link \"Other\" https://other.example/x");
    assert!(text.lines().any(|l| l.ends_with("link \"Up\"")), "{text}");
    let far = text.lines().find(|l| l.contains("link \"Far\"")).unwrap();
    assert!(far.ends_with("x…"), "{far}");

    // States and names given for screen readers.
    let agree = reference(&text, "checkbox \"Agree\" (checked)");
    reference(&text, "switch \"Dark mode\" (not checked)");
    reference(&text, "tab \"Details\" (selected)");
    reference(&text, "button \"More\" (closed) (disabled)");
    browser.click(&tab, agree).await.unwrap();
    let after = text_of_page(&browser, &tab).await;
    assert_eq!(reference(&after, "\"Agree\" (not checked)"), agree);

    // What is cut says so.
    assert!(
        text.contains("| Size 30 | … (4 more; `type` one by name)"),
        "{text}"
    );
    assert!(text.contains("w…\" (300 characters)"), "{text}");
    reference(&text, "editable \"Letter\" = \"Dear all.");
    assert!(text.contains("Dear all. Bye\""), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_frame_of_another_site_is_named_without_its_query() {
    let other = site().await;
    let Some((browser, tab, _, _profile)) = hidden_at(&format!("/frames?{other}")).await else {
        return;
    };
    let text = text_of_page(&browser, &tab).await;
    assert!(text.contains("## Second page"), "its own is read: {text}");
    has(
        &text,
        &format!("(a frame from {other}/next that cannot be read; `screenshot` shows it)"),
    );
    assert!(!text.contains("hush") && !text.contains("/pixel"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn fields_that_take_no_typed_text_are_set_and_boxes_drawn_by_a_label_are_ticked() {
    let Some((browser, tab, _, _profile)) = hidden_at("/form").await else {
        return;
    };
    let text = text_of_page(&browser, &tab).await;
    let field = |name: &str| reference(&text, name);
    for (name, wanted) in [
        ("(date) \"Arrive\"", "2027-01-05"),
        ("(time) \"At\"", "14:30"),
        ("(color) \"Shade\"", "#AABBCC"),
        ("(range) \"Guests\"", "5"),
    ] {
        browser
            .type_text(&tab, field(name), wanted, false)
            .await
            .unwrap();
    }
    // What a field did not take leaves it as it was, says what it takes,
    // and is not repeated.
    for (name, wrong, takes) in [
        ("(date) \"Arrive\"", "Jan 5", "it takes 2027-01-05"),
        ("(range) \"Guests\"", "90", "a number from 1 to 8"),
        ("(date) \"Locked\"", "2027-01-05", "cannot be changed"),
    ] {
        let refused = browser
            .type_text(&tab, field(name), wrong, false)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains(takes) && !refused.contains("Jan 5"),
            "{refused}"
        );
    }
    let no_option = browser
        .type_text(&tab, field("list \"Tea\""), "hunter2hunter2", false)
        .await
        .unwrap_err()
        .to_string();
    assert!(no_option.contains("no such option") && !no_option.contains("hunter2"));

    // Each box is there once, by its own number, whichever way it is drawn.
    assert!(
        !text.contains("clickable") && !text.contains("Never shown"),
        "{text}"
    );
    for name in ["\"Send me news\"", "\"I agree to the terms\""] {
        assert!(
            text.contains(&format!("checkbox {name} (not checked)")),
            "{text}"
        );
        browser
            .click(&tab, field(&format!("checkbox {name}")))
            .await
            .unwrap();
    }
    let after = text_of_page(&browser, &tab).await;
    has(
        &after,
        &format!(
            "[{}] checkbox \"Send me news\" (checked)",
            field("Send me news")
        ),
    );
    assert!(
        after.contains("\"I agree to the terms\" (checked)"),
        "{after}"
    );
    assert!(after.contains("\"Arrive\" = \"2027-01-05\""), "{after}");

    // Enter reaches the field that was set.
    browser
        .type_text(&tab, field("(time) \"At\""), "15:45", true)
        .await
        .unwrap();
    let sent = text_of_page(&browser, &tab).await;
    assert!(
        sent.contains("arrive=2027-01-05&at=15%3A45&shade=%23aabbcc&guests=5"),
        "{sent}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_covered_control_is_not_pressed_and_says_what_covers_it() {
    let Some((browser, tab, _, _profile)) = hidden_at("/covered").await else {
        return;
    };
    let text = text_of_page(&browser, &tab).await;
    let title = || async { browser.after(&tab).await["title"].clone() };
    let covered = browser
        .click(&tab, reference(&text, "Pay later"))
        .await
        .unwrap_err()
        .to_string();
    let notice = reference(&text, "clickable \"We value");
    assert!(
        covered.contains(&format!("is covered by [{notice}] \"We value")),
        "{covered}"
    );
    assert_eq!(title().await, "Covered", "nothing was pressed");
    // Typing reaches the field without pressing what covers it.
    let name = reference(&text, "\"Name\"");
    browser.type_text(&tab, name, "Ada", false).await.unwrap();
    assert_eq!(title().await, "Covered");
    assert!(text_of_page(&browser, &tab)
        .await
        .contains("\"Name\" = \"Ada\""));

    // Once it is gone the same number works, although the page scrolls
    // there slowly.
    browser
        .click(&tab, reference(&text, "Accept"))
        .await
        .unwrap();
    browser
        .click(&tab, reference(&text, "Pay later"))
        .await
        .unwrap();
    assert_eq!(title().await, "Paid");
    browser
        .click(&tab, reference(&text, "several lines"))
        .await
        .unwrap();
    assert_eq!(title().await, "Second");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_click_presses_the_control_it_names_however_it_is_drawn() {
    let Some((browser, tab, _, _profile)) = hidden_at("/widgets").await else {
        return;
    };
    let text = text_of_page(&browser, &tab).await;
    has(&text, "Sencha | | 12");
    assert_eq!(text.matches("\"Dark mode\"").count(), 1, "{text}");
    let before = &text[..text.find("Sencha | | 12").unwrap()];
    let row = before.trim_end().lines().last().unwrap();
    let row = row.strip_suffix("] clickable").unwrap()[1..]
        .parse()
        .unwrap();
    browser.click(&tab, row).await.unwrap();
    assert_eq!(browser.after(&tab).await["title"], "sencha");
    for (name, pressed) in [
        ("checkbox \"icheck\"", "icheck"),
        ("checkbox \"bare\"", "bare"),
        ("checkbox \"Bootstrap\"", "bootstrap"),
        ("checkbox \"Material\"", "material"),
        ("radio \"Ring\"", "radio"),
        ("checkbox \"in-row\"", "row"),
        ("field \"when\"", "picker"),
        ("checkbox \"Dark mode\" (not checked)", "dark true"),
        ("field (file) \"Upload\"", "file"),
        ("\"Card one\"", "opened one"),
        ("\"Delete one\"", "deleted one"),
        ("\"Card two\"", "opened two"),
        ("\"Delete two\"", "deleted two"),
        ("\"Photo\"", "photo"),
        ("\"Entry\"", "entry"),
        ("link \"Green tea\"", "tea"),
        ("link \"All teas\"", "all"),
        ("checkbox \"in-shadow\"", "shadow"),
        ("\"Outer\"", "outer"),
    ] {
        browser.eval_for_tests(&tab, "document.title = '-'").await;
        let clicked = browser.click(&tab, reference(&text, name)).await;
        assert!(clicked.is_ok(), "{name}: {clicked:?}");
        assert_eq!(browser.after(&tab).await["title"], pressed, "{name}");
    }

    // All of this card is its two buttons.
    browser.eval_for_tests(&tab, "document.title = '-'").await;
    let refused = browser
        .click(&tab, reference(&text, "\"Card three\""))
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("covered by ["), "{refused}");
    assert_eq!(browser.after(&tab).await["title"], "-");
}

/// Click each control of `text` named here and compare the title after with
/// what the control named sets.
async fn each_presses(browser: &Browser, tab: &str, text: &str, controls: &[(&str, &str)]) {
    for (name, pressed) in controls {
        browser.eval_for_tests(tab, "document.title = '-'").await;
        let clicked = browser.click(tab, reference(text, name)).await;
        assert!(clicked.is_ok(), "{name}: {clicked:?}");
        assert_eq!(browser.after(tab).await["title"], *pressed, "{name}");
    }
}

/// Click `name`, which has to be refused with nothing pressed.
async fn refusal(browser: &Browser, tab: &str, text: &str, name: &str) -> String {
    browser.eval_for_tests(tab, "document.title = '-'").await;
    let refused = browser.click(tab, reference(text, name)).await;
    assert_eq!(browser.after(tab).await["title"], "-", "{name}");
    refused.expect_err(name).to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_field_is_pressed_through_what_the_page_draws_for_it() {
    let Some((browser, tab, _, _profile)) = hidden_at("/faces").await else {
        return;
    };
    let text = text_of_page(&browser, &tab).await;
    let named = [
        ("checkbox \"onoff\"", "onoff"),
        ("\"Country\"", "country"),
        ("\"City\"", "city"),
    ];
    each_presses(&browser, &tab, &text, &named).await;
    // Words over a button that is drawn itself are in the way, and so is
    // another control over a field.
    let ten = reference(&text, "\"Ten\"");
    for (name, why) in [
        ("button \"Send\"", "covered by \"Sending\"".to_string()),
        ("field \"age\"", format!("covered by [{ten}] \"Ten\"")),
        ("link \"Not yet\"", "takes no clicks now".to_string()),
    ] {
        let refused = refusal(&browser, &tab, &text, name).await;
        assert!(refused.contains(&why), "{name}: {refused}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_control_is_pressed_beside_a_small_one_on_its_middle() {
    let Some((browser, tab, _, _profile)) = hidden_at("/faces").await else {
        return;
    };
    let text = text_of_page(&browser, &tab).await;
    let named = [
        ("link \"Report.pdf\"", "report"),
        ("link \"Photo\"", "photo"),
        ("link \"Star\"", "star"),
    ];
    each_presses(&browser, &tab, &text, &named).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_click_presses_what_it_names_whatever_opens_under_the_mouse() {
    let Some((browser, tab, _, _profile)) = hidden_at("/hover").await else {
        return;
    };
    let text = text_of_page(&browser, &tab).await;
    let named = [
        ("\"Black tea\"", "tea"),
        ("\"Products\"", "products"),
        // It lies under the menu the mouse has just opened.
        ("\"Start trial\"", "started"),
    ];
    each_presses(&browser, &tab, &text, &named).await;
    let refused = refusal(&browser, &tab, &text, "\"Pot\"").await;
    assert!(
        refused.contains("covered by \"Quick view\" as soon as the mouse is on it"),
        "{refused}"
    );
    // Typing clicks the field too.
    let amount = reference(&text, "\"Amount\"");
    browser.type_text(&tab, amount, "2", false).await.unwrap();
    assert_eq!(browser.after(&tab).await["title"], "amount");
    let after = text_of_page(&browser, &tab).await;
    assert!(after.contains("\"Amount\" = \"2\""), "{after}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_control_in_a_closed_section_is_not_said_to_be_pressed() {
    let Some((browser, tab, _, _profile)) = hidden_at("/closed").await else {
        return;
    };
    let text = text_of_page(&browser, &tab).await;
    for name in ["\"Export data\"", "\"alone\""] {
        let refused = refusal(&browser, &tab, &text, name).await;
        assert!(
            refused.contains("not visible") && refused.contains("closed section"),
            "{name}: {refused}"
        );
    }
    let named = [("\"Danger zone\"", "-"), ("\"Export data\"", "exported")];
    each_presses(&browser, &tab, &text, &named).await;
    each_presses(&browser, &tab, &text, &[("\"Half\"", "half")]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_click_waits_for_what_is_going_away() {
    let Some((browser, tab, _, _profile)) = hidden_at("/fades").await else {
        return;
    };
    let text = text_of_page(&browser, &tab).await;
    let named = [("\"Dismiss\"", "-"), ("\"Save\"", "saved")];
    each_presses(&browser, &tab, &text, &named).await;
}

/// A page nobody sees answers a move of the mouse only when it is drawn.
#[tokio::test(flavor = "multi_thread")]
async fn a_click_out_of_sight_looks_under_the_mouse_without_waiting_for_it() {
    let Some(Shared {
        browser,
        site,
        _profile,
    }) = shared().await
    else {
        return;
    };
    let url = format!("{site}/hover");
    let tab = browser.open(&url, None, &who("ada")).await.unwrap();
    let text = text_of_page(&browser, &tab).await;
    // A busy computer may lose the first click on a page it never drew.
    for _ in 0..3 {
        browser
            .click(&tab, reference(&text, "\"Products\""))
            .await
            .unwrap();
        if browser.after(&tab).await["title"] == "products" {
            break;
        }
    }
    let started = Instant::now();
    let named = [("\"Start trial\"", "started"), ("\"Black tea\"", "tea")];
    each_presses(&browser, &tab, &text, &named).await;
    assert!(started.elapsed() < Duration::from_secs(3), "slow to click");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_click_does_not_press_what_is_over_a_control() {
    let Some((browser, tab, site, _profile)) = hidden_at("/over").await else {
        return;
    };
    let text = text_of_page(&browser, &tab).await;
    let whole_card = reference(&text, "\"Whole card\"");
    let delete = reference(&text, "link \"Delete\"");
    for (name, why) in [
        ("\"At the top\"", "covered by \"Shop\"".to_string()),
        ("\"Save\"", "covered by \"div\"".to_string()),
        ("\"Edit\"", format!("covered by [{delete}] \"Delete\"")),
        (
            "\"Sold out\"",
            format!("covered by [{whole_card}] \"Tea Sold"),
        ),
        ("\"far\"", "is not visible".to_string()),
    ] {
        let refused = browser.click(&tab, reference(&text, name)).await;
        let refused = refused.expect_err(name).to_string();
        assert!(refused.contains(&why), "{name}: {refused}");
        assert_eq!(browser.after(&tab).await["title"], "-", "{name}");
    }
    // A field out of sight still takes text.
    let far = reference(&text, "\"far\"");
    browser.type_text(&tab, far, "Ada", false).await.unwrap();
    let after = text_of_page(&browser, &tab).await;
    assert!(after.contains("\"far\" = \"Ada\""), "{after}");
    // What is free of it is pressed.
    for (name, pressed) in [("\"Pay\"", "paid"), ("\"Send\"", "sent")] {
        browser.click(&tab, reference(&text, name)).await.unwrap();
        assert_eq!(browser.after(&tab).await["title"], pressed);
    }

    let ada = who("ada");
    let tab = browser
        .open(&format!("{site}/backdrop"), Some(&tab), &ada)
        .await
        .unwrap();
    let pay = reference(&text_of_page(&browser, &tab).await, "\"Pay\"");
    let refused = browser.click(&tab, pay).await.unwrap_err().to_string();
    assert!(refused.contains("covered by \"layer\""), "{refused}");

    // Through a frame's border and padding, and not through what is over it.
    let tab = browser
        .open(&format!("{site}/framed"), Some(&tab), &ada)
        .await
        .unwrap();
    let text = text_of_page(&browser, &tab).await;
    let inner: Vec<&str> = text.lines().filter(|l| l.contains("\"Inner\"")).collect();
    let covered = browser.click(&tab, reference(inner[1], "Inner")).await;
    let covered = covered.unwrap_err().to_string();
    assert!(covered.contains("covered by \"Notice\""), "{covered}");
    assert_eq!(browser.after(&tab).await["title"], "-");
    browser
        .click(&tab, reference(inner[0], "Inner"))
        .await
        .unwrap();
    assert_eq!(browser.after(&tab).await["title"], "pressed");
}

#[tokio::test(flavor = "multi_thread")]
async fn fields_of_a_group_that_is_off_are_not_changed() {
    let Some((browser, tab, _, _profile)) = hidden_at("/off").await else {
        return;
    };
    let text = text_of_page(&browser, &tab).await;
    for (name, wanted) in [
        ("\"Day\"", "2027-01-05"),
        ("\"Name\"", "Bo"),
        ("\"Tea\"", "Black"),
    ] {
        let line = text.lines().find(|l| l.contains(name)).unwrap();
        assert!(line.ends_with("(disabled)"), "{line}");
        let refused = browser
            .type_text(&tab, reference(&text, name), wanted, false)
            .await
            .expect_err(name)
            .to_string();
        assert!(refused.contains("cannot be changed"), "{refused}");
    }
    assert!(text.contains("button \"Book\" (disabled)"), "{text}");
    assert_eq!(text_of_page(&browser, &tab).await, text);
}

/// A peko at work in a hidden browser of its own.
async fn at_work(
    path: &str,
) -> Option<(
    Arc<BrowserDesk>,
    Arc<PekoBrowser>,
    Work,
    String,
    tempfile::TempDir,
)> {
    let (browser, tab, _, profile) = hidden_at(path).await?;
    let mut desk = desk();
    desk.settings = Settings::load(profile.path());
    let desk = Arc::new(desk);
    let peko = Arc::new(a_peko());
    peko.seat().run_for_tests(browser).await;
    lock(&desk.pekos).insert("p1".into(), Arc::clone(&peko));
    let work = desk.work(&peko).await.unwrap();
    Some((desk, peko, work, tab, profile))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_action_returns_what_changed_and_a_failed_one_the_page_and_why() {
    use crate::tools::builtin::browser::{act, page, Step};
    let Some((_desk, peko, work, tab, _profile)) = at_work("/market").await else {
        return;
    };
    let steps = |list: serde_json::Value| -> Vec<Step> {
        let list = list.as_array().unwrap().clone();
        list.iter().map(|step| Step::parse(step).unwrap()).collect()
    };
    let first = page(&work, &peko, "r1", &tab, 0, 30_000).await.unwrap();
    let text = first["text"].as_str().unwrap().to_string();
    let cancel = reference(&text, "Cancel order");
    let click = steps(json!([{"action": "click", "ref": cancel}]));

    // A run that never saw the page gets all of it.
    let unseen = act(&work, &peko, "p1", "r2", &tab, &click, false, 30_000)
        .await
        .unwrap();
    assert!(unseen["text"].as_str().unwrap().contains("Cancelled"));
    let changed = act(&work, &peko, "p1", "r1", &tab, &click, false, 30_000)
        .await
        .unwrap();
    assert_eq!(
        changed["changed"],
        format!("= ### Order 1\n~ [{cancel}] button \"Cancelled\"")
    );
    assert!(changed.get("text").is_none(), "{changed}");
    let again = act(&work, &peko, "p1", "r1", &tab, &click, false, 30_000)
        .await
        .unwrap();
    assert_eq!(again["changed"], "(nothing in the page's text changed)");

    // One that fails says why, with the page.
    let gone = steps(json!([{"action": "click", "ref": 999}]));
    let failed = act(&work, &peko, "p1", "r3", &tab, &gone, false, 30_000)
        .await
        .unwrap();
    assert_eq!(failed["success"], false);
    assert_eq!(failed["error"], "[999] is not on the page any more");
    assert!(failed["text"].as_str().unwrap().contains("Sencha | 12 | 4"));
    let listed = steps(json!([{"action": "click", "ref": 999}, {"action": "press", "key": "esc"}]));
    let failed = act(&work, &peko, "p1", "r3", &tab, &listed, true, 30_000)
        .await
        .unwrap();
    assert_eq!(
        (&failed["success"], &failed["done"]),
        (&json!(false), &json!(0))
    );
    assert!(failed["stopped"].as_str().unwrap().contains("click [999]"));

    // Nothing a page says in an error reads as the runtime's.
    let (work, peko) = (&work, &peko);
    let tab = work
        .open(&address_of(work, &tab, "/covered").await, None)
        .await
        .unwrap();
    let read = page(work, peko, "r1", &tab, 0, 30_000).await.unwrap();
    let text = read["text"].as_str().unwrap();
    let pay = steps(json!([{"action": "click", "ref": reference(text, "Pay later")}]));
    let covered = act(work, peko, "p1", "r1", &tab, &pay, false, 30_000)
        .await
        .unwrap();
    let error = covered["error"].as_str().unwrap();
    assert!(error.contains("covered by"), "{error}");
    assert!(!error.contains("<runtime-context>"), "{error}");

    // Another page is given whole, and one without text says so.
    let to_next = steps(json!([{"action": "press", "key": "Tab"}]));
    let empty = work
        .open(&address_of(work, &tab, "/empty").await, Some(&tab))
        .await
        .unwrap();
    let empty = act(work, peko, "p1", "r1", &empty, &to_next, false, 30_000)
        .await
        .unwrap();
    assert_eq!(empty["text"], "");
    assert!(
        empty["empty"].as_str().unwrap().contains("no text"),
        "{empty}"
    );
    let past = page(work, peko, "r1", "t1", 90_000, 1_000).await.unwrap();
    assert!(
        past["empty"].as_str().unwrap().contains("nothing is after"),
        "{past}"
    );
}

/// Click the control of `text` that mentions `name`, as run `run`.
async fn press(
    (work, peko): (&Work, &PekoBrowser),
    run: &str,
    tab: &str,
    text: &str,
    name: &str,
) -> serde_json::Value {
    use crate::tools::builtin::browser::{act, Step};
    let click = Step::parse(&json!({"action": "click", "ref": reference(text, name)})).unwrap();
    let done = act(work, peko, "p1", run, tab, &[click], false, 1_000)
        .await
        .unwrap();
    assert_eq!(done["success"], true, "{done}");
    done
}

/// The page as run `run` reads it, at most 1,000 characters.
async fn read_as(
    (work, peko): (&Work, &PekoBrowser),
    run: &str,
    tab: &str,
    offset: usize,
) -> String {
    let read = crate::tools::builtin::browser::page(work, peko, run, tab, offset, 1_000).await;
    read.unwrap()["text"].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn lines_that_changed_places_are_told() {
    let Some((_desk, peko, work, tab, _profile)) = at_work("/orders").await else {
        return;
    };
    let at = (&work, &*peko);
    let text = read_as(at, "r1", &tab, 0).await;
    let sorted = press(at, "r1", &tab, &text, "Sort").await;
    assert_eq!(
        sorted["changed"],
        "= [2] button \"Refresh\"\n- Red | 90\n= Green | 50\n+ Red | 90"
    );
    let swapped = press(at, "r1", &tab, &text, "Refresh").await;
    assert_eq!(
        swapped["changed"],
        "= ## Order 1\n- Shipped\n+ Pending\n= ## Order 2\n- Pending\n+ Shipped"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn references_of_a_page_are_not_taken_for_its_controls() {
    let Some((_desk, peko, work, tab, _profile)) = at_work("/paper").await else {
        return;
    };
    let at = (&work, &*peko);
    let text = read_as(at, "r1", &tab, 0).await;
    let nothing = press(at, "r1", &tab, &text, "\"Add\"").await;
    assert_eq!(nothing["changed"], "(nothing in the page's text changed)");
    let dropped = press(at, "r1", &tab, &text, "\"Drop\"").await;
    assert_eq!(
        dropped["changed"],
        "= # Paper\n= [1] Smith, On tea, 2020.\n- [2] Jones, On coffee, 2021."
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_caller_that_names_no_run_gets_the_whole_page() {
    let Some((_desk, peko, work, tab, _profile)) = at_work("/orders").await else {
        return;
    };
    let at = (&work, &*peko);
    let text = read_as(at, "", &tab, 0).await;
    for _ in 0..2 {
        let done = press(at, "", &tab, &text, "Refresh").await;
        assert!(done.get("changed").is_none(), "{done}");
        assert!(done["text"].as_str().unwrap().contains("Order 1"));
    }
    assert!(peko.state().shown.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_changed_outside_the_part_that_was_read_is_still_told() {
    let Some((_desk, peko, work, tab, _profile)) = at_work("/long").await else {
        return;
    };
    let at = (&work, &*peko);
    let text = read_as(at, "r1", &tab, 0).await;
    assert!(text.starts_with("Price: 10"), "{text}");
    // Another peko's run, or the page itself, changes the top.
    press(at, "r2", &tab, &text, "Raise").await;
    let later = read_as(at, "r1", &tab, 1_000).await;
    assert!(!later.contains("Price"), "{later}");
    let done = press(at, "r1", &tab, &text, "Nothing").await;
    assert_eq!(done["changed"], "- Price: 10\n+ Price: 99");
    let again = press(at, "r1", &tab, &text, "Nothing").await;
    assert_eq!(again["changed"], "(nothing in the page's text changed)");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_given_in_part_is_the_one_the_run_knows() {
    let Some((_desk, peko, work, tab, _profile)) = at_work("/pages").await else {
        return;
    };
    let at = (&work, &*peko);
    let text = read_as(at, "r1", &tab, 0).await;
    let second = press(at, "r1", &tab, &text, "Second").await;
    let shown = second["text"].as_str().unwrap();
    assert!(shown.contains("Page 2, line 1") && second["more"].is_string());
    // It is not given again while it stays, and going back is a change.
    let still = press(at, "r1", &tab, &text, "Second").await;
    assert_eq!(still["changed"], "(nothing in the page's text changed)");
    let back = press(at, "r1", &tab, &text, "First").await;
    assert!(back["text"].as_str().unwrap().contains("Page 1, line 1"));
    // The part it goes on with is of another page than the one it began.
    press(at, "r2", &tab, &text, "Second").await;
    read_as(at, "r1", &tab, 1_000).await;
    let start = press(at, "r1", &tab, &text, "Second").await;
    assert!(start["text"].as_str().unwrap().contains("Page 2, line 1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_change_is_told_once_and_from_its_start() {
    use crate::tools::builtin::browser::{act, Step};
    let Some((_desk, peko, work, tab, _profile)) = at_work("/more").await else {
        return;
    };
    let text = read_as((&work, &*peko), "r1", &tab, 0).await;
    let press = |name: &'static str| {
        let click = json!({"action": "click", "ref": reference(&text, name)});
        let click = [Step::parse(&click).unwrap()];
        let (work, peko, tab) = (&work, &*peko, &tab);
        async move {
            let after = act(work, peko, "p1", "r1", tab, &click, false, 1_000);
            after.await.unwrap()
        }
    };
    let loaded = press("Load").await;
    let changed = loaded["changed"].as_str().unwrap();
    assert!(changed.starts_with("= Old line 999\n+ New line 0\n"));
    assert_eq!(changed.chars().count(), 1_000);
    assert!(loaded["more"].as_str().unwrap().contains("changed"));
    let still = press("Nothing").await;
    assert_eq!(still["changed"], "(nothing in the page's text changed)");
    assert!(still.get("more").is_none());
}

/// Their hand comes back while the peko waits for a field to be free.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_typed_while_the_person_uses_the_page() {
    let Some(shared) = shared().await else { return };
    let (browser, site) = (&shared.browser, &shared.site);
    let url = format!("{site}/fades");
    let tab = browser.open(&url, None, &who("ada")).await.unwrap();
    let field = control(browser, &tab, "Note").await;
    tokio::time::sleep(turns::STILL).await;
    let typing = browser.type_text(&tab, field, "tea", false);
    let hand = async {
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let key = json!({"type": "rawKeyDown", "key": "Shift", "code": "ShiftLeft"});
            browser
                .call_for_tests(&tab, "Input.dispatchKeyEvent", key)
                .await;
        }
    };
    let typed = tokio::select! { typed = typing => typed, () = hand => unreachable!() };
    let error = typed.expect_err("their turn").to_string();
    assert!(error.contains("your owner is using"), "{error}");
    let text = text_of_page(browser, &tab).await;
    assert!(text.contains("\"Note\" = (empty)"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_secret_is_not_shown_back_in_any_form() {
    let Some((_desk, peko, work, tab, _profile)) = at_work("/typed").await else {
        return;
    };
    let at = (&work, &*peko);
    let line = |n: usize| format!("Zm9vYmFy{n}+/<&=\n");
    let key = format!(
        "-----BEGIN KEY-----\n{}-----END KEY-----",
        (0..12).map(line).collect::<String>()
    );
    peko.remember_typed("KEY", &key);
    let text = read_as(at, "r1", &tab, 0).await;
    for name in ["\"Area\"", "\"Rich\"", "\"Short\""] {
        let field = reference(&text, name);
        work.type_text(&tab, field, &key, false).await.unwrap();
    }
    let read = crate::tools::builtin::browser::page(&work, &peko, "r1", &tab, 0, 30_000)
        .await
        .unwrap();
    let text = read["text"].as_str().unwrap();
    assert!(!text.contains("BEGIN") && !text.contains("Zm9v"), "{text}");
    for wanted in [
        "field \"Area\" = \"[secret:KEY]",
        "editable \"Rich\" = \"[secret:KEY]\"",
        "field \"Short\" = \"[secret:KEY]\"",
        "\n[secret:KEY]\n",
        "link \"Go on\" /go?key=[secret:KEY]",
    ] {
        assert!(text.contains(wanted), "no {wanted} in:\n{text}");
    }
}

async fn address_of(work: &Work, tab: &str, path: &str) -> String {
    let at = work.place(tab).await.unwrap()["url"]
        .as_str()
        .unwrap()
        .to_string();
    url::Url::parse(&at).unwrap().join(path).unwrap().into()
}

#[tokio::test(flavor = "multi_thread")]
async fn addresses_are_opened_as_they_are_written() {
    use crate::tools::builtin::browser::whole_address;
    let Some((desk, _peko, work, tab, _profile)) = at_work("/market").await else {
        return;
    };
    let site = address_of(&work, &tab, "/").await;
    // As a link on the page is shown.
    let flat = whole_address(&work, "/flat/12?floor=2", Some(&tab)).await;
    assert_eq!(flat.unwrap(), format!("{site}flat/12?floor=2"));
    let nowhere = whole_address(&work, "/flat/12", None).await.unwrap_err();
    assert!(nowhere.to_string().contains("whole address"), "{nowhere}");
    let bare = site.trim_start_matches("http://");
    let whole = whole_address(&work, &format!("{bare}next"), None)
        .await
        .unwrap();
    let opened = work.open(&whole, None).await.unwrap();
    assert_eq!(work.place(&opened).await.unwrap()["title"], "Second");

    let file = work
        .open(&format!("{site}file"), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        file.contains("a file to download") && !file.contains("ERR_"),
        "{file}"
    );

    // A site kept back is, however its address is written.
    desk.keep_site("127.0.0.1", true).unwrap();
    let kept = work.open(&whole, None).await.unwrap_err().to_string();
    assert!(kept.contains("127.0.0.1"), "{kept}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_browser_opens_a_pekos_pages_again() {
    let Some((desk, peko, work, tab, profile)) = at_work("/market").await else {
        return;
    };
    drop(work);
    peko.state().last_used = None;
    desk.tidy().await;
    let seat = peko.seat();
    assert!(seat.running().await.is_none(), "stopped");
    assert!(seat.has_kept());

    let launch = Launch::hidden(&test_browser().unwrap(), profile.path());
    let next = Browser::launch(&launch).await.unwrap();
    seat.run_for_tests(next).await;
    let work = desk.work(&peko).await.unwrap();
    let (tabs, _) = work.tabs().await.unwrap();
    assert!(tabs.iter().any(|t| t["tab"] == json!(tab)), "{tabs:?}");
    let page = work.read(&tab, 0, 30_000).await.unwrap();
    assert!(page.text.contains("Sencha"), "{}", page.text);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_its_owner_stopped_opens_no_page_again() {
    let Some((desk, peko, work, _, _profile)) = at_work("/market").await else {
        return;
    };
    drop(work);
    peko.state().last_used = None;
    desk.tidy().await;
    assert!(peko.seat().has_kept());
    assert!(desk.stop(&peko).await, "it had a page to open");
    assert!(!peko.seat().has_kept());
    assert!(!desk.stop(&peko).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peko_stopped_at_the_shared_browser_leaves_the_others_their_pages() {
    let desk = Arc::new(desk());
    let at_the_shared_one = |id: &str| {
        Arc::new(PekoBrowser {
            who: who(id),
            own: Seat::new(std::path::PathBuf::from("/nonexistent"), false),
            seat: RwLock::new(Arc::clone(&desk.shared)),
            state: Mutex::default(),
        })
    };
    let (ada, nova) = (at_the_shared_one("ada"), at_the_shared_one("nova"));
    // Put away when idle, and ended without the engine.
    for idle in [true, false] {
        let Some((browser, _, site, _profile)) = hidden_at("/market").await else {
            return;
        };
        browser.open(&site, None, &nova.who).await.unwrap();
        desk.shared.run_for_tests(Arc::clone(&browser)).await;
        if idle {
            desk.shared.put_away().await;
        } else {
            browser.end_for_tests().await;
        }
        assert!(desk.stop(&ada).await, "ada's page, idle: {idle}");
        assert!(!desk.stop(&ada).await);
        assert!(desk.shared.has_kept(), "nova's");
        assert!(desk.stop(&nova).await);
        assert!(!desk.shared.has_kept());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_is_read_clicked_and_typed_into_over_the_pipe() {
    reads_clicks_and_types(Transport::Pipe).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_is_read_clicked_and_typed_into_over_the_port() {
    reads_clicks_and_types(Transport::Port).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_gets_pictures_and_its_input_reaches_the_page() {
    let Some(executable) = test_browser() else {
        eprintln!("skipped: PEKO_TEST_BROWSER is not set");
        return;
    };
    let profile = tempfile::tempdir().unwrap();
    let browser = Browser::launch(&Launch::hidden(&executable, profile.path()))
        .await
        .unwrap();
    let tab = browser
        .open(&site().await, None, &who("ada"))
        .await
        .unwrap();

    // On Windows the window's borders are taken off the usual size.
    let usual = browser.eval_for_tests(&tab, "innerWidth").await;

    // A phone-sized view: a picture arrives, within the size limit.
    let frame = browser
        .frame(&tab, 390, 700, 0, Duration::from_secs(10))
        .await
        .unwrap()
        .expect("a first picture");
    assert!(frame.data.starts_with("/9j/"), "a JPEG");
    assert!(frame.data.len() <= engine::MAX_FRAME_BASE64);
    assert_eq!((frame.width, frame.height), (390, 700));
    // The page is laid out to the viewer's size.
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    let width = browser.eval_for_tests(&tab, "innerWidth").await;
    assert_eq!(width, json!(390));

    // The viewer clicks where the Count button is, types, and the page
    // changes; a newer picture follows.
    let count = reference(&page.text, "Count");
    let at = browser
        .eval_for_tests(
            &tab,
            &format!("(() => {{ const r = globalThis.__pekoRefs.get({count}).getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; }})()"),
        )
        .await;
    browser
        .input(&tab, &[json!({"t": "click", "x": at[0], "y": at[1]})])
        .await
        .unwrap();
    let next = browser
        .frame(&tab, 390, 700, frame.seq, Duration::from_secs(10))
        .await
        .unwrap()
        .expect("a picture after the click");
    assert!(next.seq > frame.seq);
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert!(page.text.contains("Clicked 1"), "{}", page.text);

    let search = reference(&page.text, "Search");
    browser.click(&tab, search).await.unwrap();
    browser
        .input(
            &tab,
            &[
                json!({"t": "text", "text": "white tea"}),
                json!({"t": "key", "key": "Enter"}),
            ],
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert!(page.text.contains("q=white+tea"), "{}", page.text);
    assert!(browser
        .input(&tab, &[json!({"t": "nonsense"})])
        .await
        .is_err());

    // Ending the watch lays the tab out at its usual size again.
    browser.end_watch().await;
    assert_eq!(browser.eval_for_tests(&tab, "innerWidth").await, usual);
}

fn desk() -> BrowserDesk {
    BrowserDesk::new(
        std::path::Path::new("/nonexistent/runtime"),
        std::sync::Arc::new(peko_session::InboxRegistry::new(
            crate::async_exec::executor::executor::default_inbox_factory(),
        )),
        Weak::new(),
    )
}

fn a_peko() -> PekoBrowser {
    let own = Seat::new(std::path::PathBuf::from("/nonexistent/profile"), false);
    PekoBrowser {
        who: who("p1"),
        seat: RwLock::new(Arc::clone(&own)),
        own,
        state: Mutex::default(),
    }
}

fn hold(peko: &PekoBrowser, viewer: &str, seen: Instant) {
    peko.state().controller = Some(Controller {
        viewer: viewer.to_string(),
        tab: None,
        since: Utc::now(),
        last_seen: seen,
    });
}

#[tokio::test]
async fn while_the_owner_holds_control_the_peko_changes_nothing() {
    let desk = desk();
    let peko = a_peko();
    assert!(desk.not_held(&peko, None).is_ok());
    hold(&peko, "device:d1", Instant::now());
    let refused = desk.not_held(&peko, None).unwrap_err().to_string();
    assert!(
        refused.contains("your owner is using the browser"),
        "{refused}"
    );

    // Only the viewer that holds control can use it or give it back.
    let other = desk
        .input(&peko, "local", "t1", &[json!({"t": "click"})])
        .await
        .unwrap_err();
    assert!(other.to_string().contains("take control"));
    assert_eq!(
        desk.control(&peko, "local", false, None).await.unwrap(),
        ControlChange::Unchanged
    );
    assert!(peko.controller().is_some());
    assert_eq!(
        desk.control(&peko, "device:d1", false, None).await.unwrap(),
        ControlChange::Released
    );
    assert!(desk.not_held(&peko, None).is_ok());
}

#[tokio::test]
async fn a_viewer_that_went_away_loses_control_and_the_hand_off_ends() {
    let desk = desk();
    let peko = std::sync::Arc::new(a_peko());
    desk.pekos
        .lock()
        .unwrap()
        .insert("p1".into(), std::sync::Arc::clone(&peko));
    peko.state().handoff = Some(Handoff {
        why: "sign in".into(),
        tab: "t1".into(),
        url: "https://example.com/login".into(),
        session_id: None,
        at: Utc::now(),
    });

    hold(&peko, "device:d1", Instant::now());
    desk.tidy().await;
    assert!(
        peko.controller().is_some(),
        "a viewer just heard from stays"
    );
    assert!(peko.handoff().is_some());

    hold(
        &peko,
        "device:d1",
        Instant::now()
            .checked_sub(VIEWER_GONE + Duration::from_secs(1))
            .unwrap(),
    );
    desk.tidy().await;
    assert!(peko.controller().is_none());
    assert!(
        peko.handoff().is_none(),
        "the peko is told and asks again if it must"
    );
}

#[test]
fn a_hand_off_lapses_and_typed_secrets_are_taken_out_of_what_is_read() {
    let peko = a_peko();
    peko.state().handoff = Some(Handoff {
        why: "sign in".into(),
        tab: "t1".into(),
        url: "https://example.com".into(),
        session_id: None,
        at: Utc::now() - chrono::Duration::hours(HANDOFF_TTL_HOURS + 1),
    });
    assert!(peko.handoff().is_none());

    peko.remember_typed("SHOP_PASSWORD", "correct horse battery");
    peko.remember_typed("PIN", "1234");
    let read = peko.scrub("Welcome. Your password is correct horse battery and pin 1234.");
    assert_eq!(
        read, "Welcome. Your password is [secret:SHOP_PASSWORD] and pin 1234.",
        "short values would hit ordinary text and are left"
    );
}

fn a_tab(id: &str, url: &str, opened_by: Option<&str>) -> TabInfo {
    TabInfo {
        tab: id.into(),
        url: url.into(),
        title: String::new(),
        opened_by: opened_by.map(who),
        used_by: None,
    }
}

#[tokio::test]
async fn a_tab_its_owner_holds_is_closed_to_every_peko_there() {
    let desk = desk();
    let at_the_shared_one = |id: &str| {
        let peko = Arc::new(PekoBrowser {
            who: who(id),
            own: Seat::new(std::path::PathBuf::from("/nonexistent"), false),
            seat: RwLock::new(Arc::clone(&desk.shared)),
            state: Mutex::default(),
        });
        lock(&desk.pekos).insert(id.into(), Arc::clone(&peko));
        peko
    };
    let (ada, nova) = (at_the_shared_one("ada"), at_the_shared_one("nova"));
    let adas = a_tab("t1", "https://bank.example", Some("ada"));
    let novas = a_tab("t2", "https://example.com", Some("nova"));

    // One tab: closed to both of them, the rest is open.
    hold(&ada, LOCAL_VIEWER, Instant::now());
    ada.state().controller.as_mut().unwrap().tab = Some("t1".into());
    for peko in [&ada, &nova] {
        assert!(desk.not_held(peko, Some(&adas)).is_err());
        assert!(desk.not_held(peko, Some(&novas)).is_ok());
        assert!(desk.not_held(peko, None).is_ok());
    }

    // A viewer that names no tab holds all of Ada's, and only those.
    ada.state().controller.as_mut().unwrap().tab = None;
    assert!(desk.not_held(&ada, None).is_err());
    assert!(desk.not_held(&nova, Some(&adas)).is_err());
    assert!(desk.not_held(&nova, Some(&novas)).is_ok());

    // A peko with a browser of its own is not affected.
    assert!(desk.not_held(&a_peko(), Some(&adas)).is_ok());
}

#[test]
fn pekos_reach_web_pages_and_no_site_kept_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = desk();
    desk.settings = Settings::load(dir.path());
    desk.keep_site("bank.example", true).unwrap();
    for open in [
        "",
        "about:blank#peko-1",
        "https://example.com",
        "http://localhost:3000/",
        "blob:https://example.com/1",
    ] {
        assert!(desk.open_to_pekos(open).is_ok(), "{open}");
    }
    for shut in [
        "https://www.bank.example/login",
        "blob:https://bank.example/1",
        "chrome://settings",
        "chrome-extension://abc/page.html",
        "file:///etc/passwd",
    ] {
        assert!(desk.open_to_pekos(shut).is_err(), "{shut}");
    }
}

// ─── The shared browser, against a real one ────────────────────────

/// The page two pekos and a person use: counts presses and clicks, opens
/// things, and asks things.
const SHARED_PAGE: &str = r##"<!doctype html><title>Shared</title><body>
<button id="count" onclick="this.textContent = 'Clicked ' + (++window.n)">Count</button>
<button id="pop" onclick="window.open('/next?pop')">Popup</button>
<a id="new" target="_blank" href="/next?new">New tab</a>
<button id="ask" onclick="document.title = confirm('Sure?') ? 'yes' : 'no'">Ask</button>
<a id="file" href="/file">Get file</a>
<label for="q">Search</label><input id="q"><textarea id="mine" aria-label="Mine"></textarea>
<script>window.n = 0; window.own = String(window.open)</script></body>"##;

struct Shared {
    browser: Arc<Browser>,
    site: String,
    _profile: tempfile::TempDir,
}

/// A browser with windows, on a site of its own. Its folder goes when
/// `_profile` does: take that by name, `..` drops it at once.
async fn shared() -> Option<Shared> {
    let Some(executable) = test_browser() else {
        eprintln!("skipped: PEKO_TEST_BROWSER is not set");
        return None;
    };
    let profile = tempfile::tempdir().unwrap();
    let saved = profile.path().join("saved");
    std::fs::create_dir_all(profile.path().join("Default")).unwrap();
    std::fs::create_dir_all(&saved).unwrap();
    std::fs::write(
        profile.path().join("Default/Preferences"),
        json!({"download": {"default_directory": saved, "prompt_for_download": false}}).to_string(),
    )
    .unwrap();
    let browser = Browser::launch(&shown(&executable, profile.path()))
        .await
        .unwrap();
    Some(Shared {
        browser,
        site: site().await,
        _profile: profile,
    })
}

fn shown(executable: &std::path::Path, profile: &std::path::Path) -> Launch {
    Launch {
        windows: true,
        helper: Some(helper::write(profile).unwrap()),
        ..Launch::hidden(executable, profile)
    }
}

async fn control(browser: &Browser, tab: &str, name: &str) -> u64 {
    let page = browser.read(tab, 0, 30_000).await.unwrap();
    reference(&page.text, name)
}

async fn window_state(browser: &Browser, tab: &str) -> String {
    let info = browser
        .call_for_tests(tab, "Browser.getWindowForTarget", json!({}))
        .await;
    info["bounds"]["windowState"].as_str().unwrap().to_string()
}

/// Also once the browser has put the helper to sleep, which it does after
/// half a minute without work.
#[tokio::test(flavor = "multi_thread")]
async fn a_pekos_tabs_are_in_a_group_with_its_name() {
    let Some(Shared {
        browser,
        site,
        _profile,
    }) = shared().await
    else {
        return;
    };
    let (ada, nova) = (who("ada"), who("nova"));
    browser.open(&site, None, &ada).await.unwrap();
    browser.open(&site, None, &nova).await.unwrap();
    browser.stop_helper_for_tests().await;
    let started = std::time::Instant::now();
    browser.open(&site, None, &ada).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(3), "slow to open");
    assert_eq!(
        browser.groups_for_tests().await,
        json!([["Ada", 2], ["Nova", 1]])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn two_pekos_work_out_of_sight_and_open_nothing_in_front() {
    let Some(Shared {
        browser,
        site,
        _profile,
    }) = shared().await
    else {
        return;
    };
    let (ada, nova) = (who("ada"), who("nova"));
    let url = format!("{site}/shared");
    let (first, second) = tokio::join!(
        browser.open(&url, None, &ada),
        browser.open(&url, None, &nova)
    );
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_ne!(first, second);
    assert_eq!(window_state(&browser, &first).await, "minimized");

    // Both at once, each in its own tab.
    let (a, b) = (
        control(&browser, &first, "Count").await,
        control(&browser, &second, "Count").await,
    );
    let (a, b) = tokio::join!(browser.click(&first, a), browser.click(&second, b));
    a.unwrap();
    b.unwrap();
    for tab in [&first, &second] {
        let page = browser.read(tab, 0, 30_000).await.unwrap();
        assert!(page.text.contains("Clicked 1"), "{}", page.text);
    }

    // One peko at a tab.
    browser.claim(&first, &ada).await.unwrap();
    let busy = browser.claim(&first, &nova).await.unwrap_err().to_string();
    assert!(busy.contains("Ada is working in tab"), "{busy}");

    // What a click would open comes back as an address; a question is
    // answered in the page. Nothing comes to the front for it.
    let new = control(&browser, &first, "New tab").await;
    browser.click(&first, new).await.unwrap();
    let pop = control(&browser, &first, "Popup").await;
    browser.click(&first, pop).await.unwrap();
    assert_eq!(
        browser.take_opened(&first),
        [format!("{site}/next?new"), format!("{site}/next?pop")]
    );
    let ask = control(&browser, &first, "Ask").await;
    browser.click(&first, ask).await.unwrap();
    assert_eq!(browser.take_dialog(&first).as_deref(), Some("Sure?"));
    assert_eq!(browser.after(&first).await["title"], "yes");
    assert_eq!(window_state(&browser, &first).await, "minimized");
    assert_eq!(browser.tabs().await.unwrap().len(), 2);
    let own = browser
        .call_for_tests(
            &first,
            "Runtime.evaluate",
            json!({"expression": "String(window.open) === window.own"}),
        )
        .await;
    assert_eq!(own["result"]["value"], true, "the page has its own back");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peko_waits_for_the_persons_hand_and_gives_the_cursor_back() {
    let Some(Shared {
        browser,
        site,
        _profile,
    }) = shared().await
    else {
        return;
    };
    let ada = who("ada");
    let tab = browser
        .open(&format!("{site}/shared"), None, &ada)
        .await
        .unwrap();
    let count = control(&browser, &tab, "Count").await;

    // The person clicks into their box and types; to the page, what the
    // test sends is a hand.
    let at = browser
        .eval_for_tests(
            &tab,
            "(() => { const r = document.getElementById('mine').getBoundingClientRect(); return [r.x + 5, r.y + 5]; })()",
        )
        .await;
    // A tab that has just loaded can lose the first click (ADR-163 F19).
    // The engine waits for its own; here the person clicks again.
    let mut clicks = 0;
    while browser
        .eval_for_tests(&tab, "document.activeElement.id")
        .await
        != "mine"
    {
        clicks += 1;
        assert!(clicks <= 5, "the box never took the cursor");
        for kind in ["mousePressed", "mouseReleased"] {
            browser
                .call_for_tests(
                    &tab,
                    "Input.dispatchMouseEvent",
                    json!({"type": kind, "x": at[0], "y": at[1], "button": "left", "clickCount": 1}),
                )
                .await;
        }
    }
    println!("clicks into the box: {clicks}");
    let types = |text: &'static str| {
        let (browser, tab) = (Arc::clone(&browser), tab.clone());
        async move {
            for letter in text.chars() {
                for kind in ["keyDown", "keyUp"] {
                    browser
                        .call_for_tests(
                            &tab,
                            "Input.dispatchKeyEvent",
                            json!({"type": kind, "text": if kind == "keyDown" { letter.to_string() } else { String::new() }, "key": letter.to_string()}),
                        )
                        .await;
                }
            }
        }
    };
    types("hel").await;
    let asked = Instant::now();
    browser.click(&tab, count).await.unwrap();
    assert!(
        asked.elapsed() >= Duration::from_millis(2_800),
        "the peko waited until they were still: {:?}",
        asked.elapsed()
    );
    types("lo").await;
    let mine = "document.getElementById('mine').value";
    assert_eq!(browser.eval_for_tests(&tab, mine).await, "hello");
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert!(page.text.contains("Clicked 1"), "{}", page.text);

    // Its own input is not taken for the person's.
    let before = Instant::now();
    tokio::time::sleep(turns::STILL).await;
    for _ in 0..3 {
        browser.click(&tab, count).await.unwrap();
    }
    assert!(
        before.elapsed() < turns::STILL * 2,
        "{:?}",
        before.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pekos_download_is_refused_and_the_persons_is_saved() {
    let Some(shared) = shared().await else { return };
    let (browser, site) = (&shared.browser, &shared.site);
    let saved = shared._profile.path().join("saved");
    let files = || std::fs::read_dir(&saved).unwrap().flatten().count();

    let tab = browser
        .open(&format!("{site}/shared"), None, &who("ada"))
        .await
        .unwrap();
    let file = control(browser, &tab, "Get file").await;
    browser.click(&tab, file).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(browser.take_refused(&tab), ["report.bin"]);
    assert_eq!(files(), 0);
    let to_file = browser
        .open(&format!("{site}/file"), None, &who("ada"))
        .await;
    assert!(to_file.is_err());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(files(), 0);
    assert_eq!(browser.tabs().await.unwrap().len(), 1, "no empty tab stays");

    // A tab of the person's, which no peko touched.
    browser
        .call_for_tests(
            "",
            "Target.createTarget",
            json!({"url": format!("{site}/file"), "background": true}),
        )
        .await;
    let until = Instant::now() + Duration::from_secs(10);
    while files() == 0 && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(files(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shown_page_is_the_same_one_and_comes_back_after_its_window_closes() {
    let Some(Shared {
        browser,
        site,
        _profile,
    }) = shared().await
    else {
        return;
    };
    let ada = who("ada");
    let url = format!("{site}/shared");
    let tab = browser.open(&url, None, &ada).await.unwrap();
    let count = control(&browser, &tab, "Count").await;
    browser.click(&tab, count).await.unwrap();
    assert!(!browser.person_is_here().await);

    browser.show(Some(&tab)).await.unwrap();
    assert_eq!(window_state(&browser, &tab).await, "normal");
    assert!(browser.person_is_here().await);
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert!(page.text.contains("Clicked 1"), "not reloaded");

    // A picture of a page the person is looking at does not resize it.
    let width = browser.eval_for_tests(&tab, "innerWidth").await;
    let frame = browser
        .frame(&tab, 390, 700, 0, Duration::from_secs(10))
        .await
        .unwrap()
        .expect("a picture");
    assert_eq!(json!(frame.width), width);
    assert_eq!(browser.eval_for_tests(&tab, "innerWidth").await, width);

    // The person closes one tab of two: it stays closed. Then the window.
    let second = browser.open(&url, None, &ada).await.unwrap();
    let close = |tab: String| {
        let browser = Arc::clone(&browser);
        async move {
            let target = browser
                .call_for_tests(&tab, "Target.getTargetInfo", json!({}))
                .await["targetInfo"]["targetId"]
                .clone();
            browser
                .call_for_tests("", "Target.closeTarget", json!({"targetId": target}))
                .await;
            tokio::time::sleep(Duration::from_millis(900)).await;
        }
    };
    close(second.clone()).await;
    assert!(browser.info(&second).await.is_err());
    close(tab.clone()).await;
    assert_eq!(browser.info(&tab).await.unwrap().url, url);
    assert!(!browser.person_is_here().await);
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert!(page.text.contains("Count"), "{}", page.text);
    assert_eq!(window_state(&browser, &tab).await, "minimized");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_signs_in_with_nothing_connected_and_pekos_pages_come_back() {
    let Some(executable) = test_browser() else {
        eprintln!("skipped: PEKO_TEST_BROWSER is not set");
        return;
    };
    let profile = tempfile::tempdir().unwrap();
    let site = site().await;
    let launch = shown(&executable, profile.path());
    let browser = Browser::launch(&launch).await.unwrap();
    let tab = browser
        .open(&format!("{site}/shared"), None, &who("ada"))
        .await
        .unwrap();
    let kept = browser.kept().await;
    browser.quit().await;
    assert!(!browser.alive().await);

    // The page they are sent to signs them in.
    let person = launch
        .unconnected(&format!("{site}/sign-in"))
        .await
        .unwrap();
    let done = tokio::sync::Notify::new();
    // A moment after: Chrome itself saves a sign-in only within 30 s.
    tokio::time::sleep(Duration::from_secs(3)).await;
    done.notify_one();
    person.ended(&done).await;

    let browser = Browser::launch(&launch).await.unwrap();
    browser.take_over(kept).await;
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert!(page.text.contains("Count"), "{}", page.text);
    let me = browser
        .open(&format!("{site}/me"), Some(&tab), &who("ada"))
        .await
        .unwrap();
    let page = browser.read(&me, 0, 30_000).await.unwrap();
    assert!(page.text.contains("signed=1"), "{}", page.text);

    // One made while the engine is connected outlives a quit as well.
    browser
        .open(&format!("{site}/sign-in?again"), Some(&tab), &who("ada"))
        .await
        .unwrap();
    browser.quit().await;
    let browser = Browser::launch(&launch).await.unwrap();
    let me = browser
        .open(&format!("{site}/me"), None, &who("ada"))
        .await
        .unwrap();
    let page = browser.read(&me, 0, 30_000).await.unwrap();
    assert!(page.text.contains("again=1"), "{}", page.text);
    browser.quit().await;
}

/// Fetches the real build from Google (about 190 MB) into
/// `PEKO_TEST_BROWSER_DIR`; run by hand:
/// `PEKO_TEST_BROWSER_DIR=… cargo test -p peko --lib browser::tests::chrome_for_testing -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads about 190 MB from Google"]
async fn chrome_for_testing_downloads_and_unpacks() {
    let dir = std::path::PathBuf::from(
        std::env::var_os("PEKO_TEST_BROWSER_DIR").expect("set PEKO_TEST_BROWSER_DIR"),
    );
    let mut last = 0;
    let (downloaded, executable) = install::download(&dir, |done, total| {
        if done - last > 20 << 20 {
            last = done;
            eprintln!("{} / {:?} MB", done >> 20, total.map(|t| t >> 20));
        }
    })
    .await
    .unwrap();
    eprintln!("{} at {}", downloaded.version, executable.display());
    assert_eq!(install::downloaded(&dir), Some(executable));
}
