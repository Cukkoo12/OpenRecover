"""Writes the website (GitHub Pages, served from docs/) from strings.py and style.css.

Run from anywhere: python packaging/site/build.py
The pages load nothing from other sites and run no scripts.
"""

import json
import shutil
from html import escape
from pathlib import Path

import compare
from strings import LANGS

ROOT = Path(__file__).resolve().parents[2]
DOCS = ROOT / "docs"
SITE = "https://cukkoo12.github.io/OpenRecover/"
REPO = "https://github.com/Cukkoo12/OpenRecover"
STORE = "https://apps.microsoft.com/detail/9p7107gzt7rv"
PORTABLE = REPO + "/releases/latest/download/openrecover.exe"
RELEASES = REPO + "/releases/latest"
DONATE = "https://buymeacoffee.com/Cukkoo"

# Proves ownership to Google Search Console; keep it on the root page.
VERIFY = '<meta name="google-site-verification" content="bPQp0KdMr7LjBds7EpuGS8rWBGgvp1-UAKRZ0MSvZpE">'

# IndexNow (Bing and others): proves that address notices for this site come from us.
# Public by design.
INDEXNOW_KEY = "85772f4e12af04b7229100ff5b3daf80"

COLS, ROWS = 24, 11


def disk_map():
    """The blocks of an imaginary disk: (class, order of lighting up)."""
    cells = [""] * (COLS * ROWS)

    def run(start, length, cls):
        for i in range(start, start + length):
            cells[i] = cls

    for start, length in [(0, 31), (44, 17), (79, 26), (128, 9), (150, 38), (205, 22), (240, 7)]:
        run(start, length, "u")
    run(31, 13, "d photo")
    run(105, 23, "d doc")
    run(188, 17, "d video")
    run(198, 7, "o video")
    out, n = [], 0
    for cls in cells:
        if cls.startswith("d"):
            out.append(f'<i class="{cls}" style="--n:{n}"></i>')
            n += 1
        else:
            out.append(f'<i class="{cls}"></i>' if cls else "<i></i>")
    return "".join(out)


def url(code):
    return SITE if code == "en" else f"{SITE}{code}/"


def buttons(t):
    return (
        f'<div class="actions">'
        f'<a class="button primary" href="{STORE}">{escape(t["store"])}</a>'
        f'<a class="button" href="{PORTABLE}">{escape(t["portable"])}</a>'
        f'<a href="{RELEASES}">{escape(t["linux"])}</a>'
        f"</div>"
    )


def support(t):
    return (
        f'<section class="band" id="support"><div class="wrap">'
        f'<h2>{escape(t["support_title"])}</h2>'
        f'<p class="lead">{escape(t["support_text"])}</p>'
        f'<div class="actions"><a class="button primary" href="{DONATE}">{escape(t["support_button"])}</a>'
        f'<span>{escape(t["support_note"])}</span></div>'
        f"</div></section>"
    )


def page(code, t):
    up = "" if code == "en" else "../"
    e = lambda key: escape(t[key])

    alternates = "\n".join(
        f'<link rel="alternate" hreflang="{other["html_lang"]}" href="{url(c)}">'
        for c, other in LANGS.items()
    ) + f'\n<link rel="alternate" hreflang="x-default" href="{SITE}">'

    nav = "".join(
        f'<a href="{up}{"" if c == "en" else c + "/"}index.html" lang="{other["html_lang"]}"'
        f'{" aria-current=" + chr(34) + "page" + chr(34) if c == code else ""}>{other["name"]}</a>'
        for c, other in LANGS.items()
    )

    app = {
        "@context": "https://schema.org",
        "@type": "SoftwareApplication",
        "name": "OpenRecover",
        "applicationCategory": "UtilitiesApplication",
        "operatingSystem": "Windows, Linux",
        "description": t["description"],
        "url": url(code),
        "downloadUrl": RELEASES,
        "license": REPO + "/blob/main/LICENSE",
        "offers": {"@type": "Offer", "price": "0", "priceCurrency": "USD"},
    }

    steps = "".join(f"<li><h3>{escape(h)}</h3><p>{escape(p)}</p></li>" for h, p in t["steps"])
    can = "".join(f"<dt>{escape(h)}</dt><dd>{escape(p)}</dd>" for h, p in t["can"])
    limits = "".join(f"<li>{escape(p)}</li>" for p in t["limits"])
    faq = "".join(
        f"<details><summary>{escape(q)}</summary><p>{escape(a)}</p></details>" for q, a in t["faq"]
    )
    legend = "".join(
        f'<li><i class="{cls}"></i>{e(key)}</li>'
        for cls, key in [("u", "legend_used"), ("d", "legend_deleted"), ("o", "legend_over"), ("", "legend_free")]
    )
    files = "".join(
        f'<li class="pick-{name}" tabindex="0">{e("file_" + name)}</li>'
        for name in ("photo", "doc", "video")
    )

    return f"""<!doctype html>
<html lang="{t["html_lang"]}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{e("title")}</title>
<meta name="description" content="{e("description")}">{(chr(10) + VERIFY) if code == "en" else ""}
<link rel="canonical" href="{url(code)}">
{alternates}
<meta property="og:type" content="website">
<meta property="og:title" content="{e("title")}">
<meta property="og:description" content="{e("description")}">
<meta property="og:url" content="{url(code)}">
<meta property="og:image" content="{SITE}screenshots/results_{code}.png">
<meta name="twitter:card" content="summary_large_image">
<link rel="icon" href="{up}icon_256.png">
<link rel="stylesheet" href="{up}style.css">
<script type="application/ld+json">{json.dumps(app, ensure_ascii=False)}</script>
</head>
<body>
<header><div class="wrap">
<a class="brand" href="index.html"><img src="{up}icon_256.png" alt="">OpenRecover</a>
<nav aria-label="{e("lang_label")}">{nav}</nav>
</div></header>
<main>
<div class="wrap hero">
<div>
<h1>{e("h1")}</h1>
<p class="lead">{e("lead")}</p>
<p class="warn">{e("warn")}</p>
{buttons(t)}
</div>
<div class="map">
<h2>{e("map_title")}</h2>
<p>{e("map_note")}</p>
<div class="blocks" aria-hidden="true">{disk_map()}</div>
<ul class="legend">{legend}</ul>
<ul class="files">{files}</ul>
</div>
</div>
<section class="band"><div class="wrap">
<h2>{e("steps_title")}</h2>
<ol class="steps">{steps}</ol>
</div></section>
<section><div class="wrap">
<h2>{e("shot_title")}</h2>
<img class="shot" src="{up}screenshots/results_{code}.png" width="1493" height="972" loading="lazy" alt="{e("shot_alt")}">
</div></section>
<section class="band"><div class="wrap split">
<div><h2>{e("can_title")}</h2><dl>{can}</dl></div>
<div><h2>{e("limits_title")}</h2><ul class="limits">{limits}</ul></div>
</div></section>
<section><div class="wrap">
<h2>{e("faq_title")}</h2>
{faq}
</div></section>
{support(t)}
</main>
<footer><div class="wrap">
<h2>{e("cta_title")}</h2>
{buttons(t)}
<div class="links">
<a href="{REPO}">{e("source")}</a>
<a href="{REPO}/blob/main/PRIVACY.md">{e("privacy")}</a>
<a href="{REPO}/issues">{e("issues")}</a>
<a href="#support">{e("support_link")}</a>
<a href="{up}compare/index.html" lang="en">Compare with Recuva and PhotoRec</a>
</div>
</div></footer>
</body>
</html>
"""


def check_languages():
    reference = LANGS["en"]
    for code, t in LANGS.items():
        assert t.keys() == reference.keys(), f"{code}: keys differ from en"
        for key, value in reference.items():
            if isinstance(value, list):
                assert len(t[key]) == len(value), f"{code}: {key} has {len(t[key])} items"
        for name in (f"screenshots/results_{code}.png", "icon_256.png"):
            assert (DOCS / name).is_file(), f"missing docs/{name}"


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8", newline="\n")


def main():
    check_languages()
    for code, t in LANGS.items():
        write(DOCS / ("" if code == "en" else code) / "index.html", page(code, t))
    shutil.copyfile(Path(__file__).with_name("style.css"), DOCS / "style.css")
    # Serve the files as they are, without Jekyll.
    write(DOCS / ".nojekyll", "")
    write(DOCS / f"{INDEXNOW_KEY}.txt", INDEXNOW_KEY)
    write(DOCS / "compare" / "index.html", compare.page(SITE, STORE))
    addresses = [url(code) for code in LANGS] + [SITE + "compare/"]
    urls = "".join(f"<url><loc>{address}</loc></url>\n" for address in addresses)
    write(
        DOCS / "sitemap.xml",
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n'
        f"{urls}</urlset>\n",
    )
    print(f"{len(LANGS)} pages written to {DOCS}")


if __name__ == "__main__":
    main()
