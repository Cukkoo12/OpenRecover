"""Writes the test tree for run.sh: photos, documents, nested folders with
long and Turkish names, and a folder of 150 files (several clusters)."""
import os
import random
import sys

root = sys.argv[1]
random.seed(7)


def blob(n):
    return bytes(random.getrandbits(8) for _ in range(n))


files = {
    "DCIM/100CANON/IMG_0001.JPG": b"\xFF\xD8\xFF\xE0" + blob(300_000) + b"\xFF\xD9",
    "DCIM/100CANON/IMG_0002.JPG": b"\xFF\xD8\xFF\xE0" + blob(1_200_000) + b"\xFF\xD9",
    "DCIM/100CANON/tatil fotoğrafı uzun adlı.jpg": b"\xFF\xD8\xFF\xE0" + blob(90_000),
    "Belgeler/notes.txt": b"merhaba\n" * 5000,
    "Belgeler/Ödevler/çekirdek rapor.pdf": b"%PDF-1.7\n" + blob(200_000),
    "Belgeler/Ödevler/Derin/klasör/dosya.zip": b"PK\x03\x04" + blob(50_000),
    "kokteki.png": b"\x89PNG\r\n\x1a\n" + blob(20_000),
    "Muzik/sarki.mp3": b"ID3" + blob(700_000),
}
for i in range(150):
    files[f"Buyuk/dosya_numarasi_{i:03d}_uzun_ad.txt"] = (f"file {i}\n" * (i + 1)).encode()
for p, data in files.items():
    full = os.path.join(root, p)
    os.makedirs(os.path.dirname(full), exist_ok=True)
    with open(full, "wb") as f:
        f.write(data)
