#!/usr/bin/env python3
"""Fabrique les deux listes de villes embarquées, depuis GeoNames (https://www.geonames.org, licence CC BY 4.0).

  * `cities.tsv.gz` (lieux de la recherche, `src/search_query.rs`) depuis `cities15000.txt` ;
  * `geonames_cities5000.tsv.gz` (pré-remplissage de la position du Capitaine, `src/cities.rs`) depuis `cities5000.txt`.

Données : GeoNames (https://www.geonames.org), licence CC BY 4.0. Une ligne par nom : `nom sans accents<TAB>lat<TAB>lon`,
de la ville la plus peuplée à la moins peuplée ; les grandes villes (100 000 habitants et plus) ont aussi leurs autres noms
(« londres », « bruxelles »…).

    curl -O https://download.geonames.org/export/dump/cities15000.zip && unzip cities15000.zip
    python3 src/data/cities_build.py cities15000.txt src/data/cities.tsv.gz
    curl -O https://download.geonames.org/export/dump/cities5000.zip && unzip cities5000.zip
    python3 src/data/cities_build.py --position cities5000.txt src/data/geonames_cities5000.tsv.gz

Liste de la position : une ligne par ville, `nom<TAB>nom ASCII (vide si identique)<TAB>pays<TAB>lat<TAB>lon<TAB>population`,
de la plus peuplée à la moins peuplée.
"""
import gzip
import re
import sys
import unicodedata

position = sys.argv[1] == '--position'
src, dst = sys.argv[2 if position else 1], sys.argv[3 if position else 2]


def fold(s):
    s = unicodedata.normalize('NFKD', s.lower())
    s = ''.join(c for c in s if not unicodedata.combining(c))
    return re.sub(r"[-'’.]", ' ', s).strip()


if position:
    rows = []
    for line in open(src, encoding='utf-8'):
        f = line.rstrip('\n').split('\t')
        rows.append((f[1], f[2] if f[2] != f[1] else '', f[8], round(float(f[4]), 3), round(float(f[5]), 3), int(f[14] or 0)))
    rows.sort(key=lambda r: -r[5])
    data = ('\n'.join(f'{n}\t{a}\t{cc}\t{la:.3f}\t{lo:.3f}\t{p}' for n, a, cc, la, lo, p in rows) + '\n').encode()
    open(dst, 'wb').write(gzip.compress(data, 9, mtime=0))
    print(len(rows), 'villes', len(data), 'octets')
    sys.exit(0)

ok = re.compile(r'^[a-z0-9 ]{2,40}$')
rows = []
for line in open(src, encoding='utf-8'):
    f = line.rstrip('\n').split('\t')
    pop = int(f[14] or 0)
    names = {fold(f[1]), fold(f[2])} | ({fold(a) for a in f[3].split(',') if a} if pop >= 100000 else set())
    for n in names:
        n = re.sub(r'\s+', ' ', n)
        if ok.match(n):
            rows.append((pop, n, round(float(f[4]), 2), round(float(f[5]), 2)))
rows = list({(n, la, lo): (p, n, la, lo) for p, n, la, lo in rows}.values())
rows.sort(key=lambda r: (-r[0], r[1]))
data = ('\n'.join(f'{n}\t{la}\t{lo}' for _, n, la, lo in rows) + '\n').encode()
open(dst, 'wb').write(gzip.compress(data, 9, mtime=0))
print(len(rows), 'noms', len(data), 'octets')
