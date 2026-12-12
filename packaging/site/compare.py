"""The comparison page (English only), written to docs/compare/ by build.py.

Claims about other programs come from their makers' pages; check them again
and move CHECKED forward when changing the table.
"""

from html import escape

CHECKED = "12 December 2026"
TITLE = "OpenRecover, Recuva, PhotoRec and Windows File Recovery compared"
DESCRIPTION = (
    "An honest comparison of free file recovery tools: what OpenRecover, Recuva, "
    "PhotoRec and Windows File Recovery can do, and when to pick each one."
)

TOOLS = ("OpenRecover", "Recuva", "PhotoRec", "Windows File Recovery")

ROWS = [
    ("Price", "Free", "Free, with a paid Professional edition", "Free", "Free"),
    ("Open source", "Yes, MIT", "No", "Yes, GPL", "No"),
    ("Interface", "Graphical, plus command line", "Graphical",
     "Text menus, plus the graphical QPhotoRec", "Command line only"),
    ("Runs on", "Windows, Linux", "Windows", "Windows, Linux, macOS and others", "Windows"),
    ("File systems", "NTFS, exFAT, FAT32, ext2/3/4", "NTFS, exFAT, FAT, ext2/3/4",
     "Reads the raw data, so FAT, NTFS, exFAT, ext2/3/4, HFS+ and more", "NTFS, exFAT, FAT"),
    ("Keeps file names and folders", "Yes, when the file system still has them",
     "Yes, when the file system still has them", "No", "Yes, when the file system still has them"),
    ("Finds files by their content", "Yes, common photo, video, document and archive formats",
     "Yes, deep scan", "Yes, about 300 file families", "Yes, signature mode"),
    ("Preview before recovering", "Yes", "Yes", "No", "No"),
    ("Track record", "New, released in 2026", "Long established", "Long established",
     "Made by Microsoft"),
]

PICKS = [
    ("PhotoRec", "you need an unusual file format, you are on a Mac, or the file system is badly "
     "damaged and file names don't matter."),
    ("Recuva", "you want a simple, long-established Windows program."),
    ("Windows File Recovery", "you prefer a tool from Microsoft and are comfortable typing commands."),
    ("TestDisk", "a partition table needs repairing. It comes with PhotoRec."),
    ("OpenRecover", "you want names, folders and a preview in one free, open-source window, "
     "on Windows or Linux, or want to image a failing drive first."),
]

SOURCES = [
    ("PhotoRec", "https://www.cgsecurity.org/wiki/PhotoRec"),
    ("Recuva", "https://www.ccleaner.com/recuva"),
    ("Recuva on Wikipedia", "https://en.wikipedia.org/wiki/Recuva"),
    ("Windows File Recovery",
     "https://support.microsoft.com/en-us/windows/experience/backup-recovery/windows-file-recovery"),
]


def page(site, download):
    head = "".join(f'<th scope="col">{escape(name)}</th>' for name in TOOLS)
    body = "".join(
        f'<tr><th scope="row">{escape(label)}</th>'
        + "".join(f"<td>{escape(cell)}</td>" for cell in cells)
        + "</tr>"
        for label, *cells in ROWS
    )
    picks = "".join(f"<dt>Pick {escape(name)} if</dt><dd>{escape(why)}</dd>" for name, why in PICKS)
    sources = ", ".join(f'<a href="{url}">{escape(name)}</a>' for name, url in SOURCES)
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{escape(TITLE)}</title>
<meta name="description" content="{escape(DESCRIPTION)}">
<link rel="canonical" href="{site}compare/">
<meta property="og:title" content="{escape(TITLE)}">
<meta property="og:description" content="{escape(DESCRIPTION)}">
<meta property="og:url" content="{site}compare/">
<link rel="icon" href="../icon_256.png">
<link rel="stylesheet" href="../style.css">
</head>
<body>
<header><div class="wrap">
<a class="brand" href="../index.html"><img src="../icon_256.png" alt="">OpenRecover</a>
</div></header>
<main>
<section><div class="wrap">
<h1>Which free recovery tool should you use?</h1>
<p class="lead">We make OpenRecover, so weigh this page with that in mind. It is the newest tool here, and the others do some things better.</p>
<div class="table"><table>
<thead><tr><td></td>{head}</tr></thead>
<tbody>{body}</tbody>
</table></div>
</div></section>
<section class="band"><div class="wrap">
<h2>Pick by what you need</h2>
<dl>{picks}</dl>
<p>Whichever you use: stop saving to the drive first, and recover to a different one.</p>
<div class="actions"><a class="button primary" href="{download}">Get OpenRecover</a></div>
<p class="note">Checked on {CHECKED} against these pages: {sources}. Tell us if something is out of date. Product names belong to their owners.</p>
</div></section>
</main>
</body>
</html>
"""
