#!/usr/bin/env bash
# Fetch, check, normalise and merge the real-world part of the Geographica
# benchmark (Garbis, Kyzirakos, Koubarakis, ISWC 2013). Like bench/geo/gen.sh it
# prints one path on stdout: the merged N-Triples corpus in the cache directory.
#
#   bench/geo/geographica.sh          # -> /tmp/geographica/geographica.nt
#
# The upstream tarballs and the merged corpus are never committed. Both are
# pinned by sha256. If one differs, the script fails, so that nobody measures
# other data without noticing.
#
# NORMALISATION: every wktLiteral in the upstream files begins with the anchor
# `<http://www.opengis.net/def/crs/EPSG/4326> `, but its coordinates are written
# lon/lat. EPSG:4326 is lat/lon, and the OGC form of the IRI has a `/0/` version
# segment. Left as they are, jena-geosparql would swap the axes, and sparq-geo
# would read the IRI as an unknown `Crs::Other` that doesn't match the constants
# of the queries. The script strips the anchor. Every literal is then plain CRS84
# (lon/lat as written), which is what Geographica means, and both engines see the
# same coordinates. The constants in bench/geo/queries-geographica/*.rq are plain
# CRS84 upstream already.
#
# TUNABLES (env):
#   GEOGRAPHICA_CACHE_DIR   cache dir                 (default /tmp/geographica)
#   GEO_FETCH_GEOGRAPHICA   0 = never download (absent tarball -> fail; default 1)
#
# SCRATCH: rm -rf /tmp/geographica  (regenerable; about 850 MB)
set -euo pipefail

BASE_URL="https://geographica2.di.uoa.gr/datasets"
# <name> <sha256 of name.tar.xz>, in the order in which they are merged.
SLICES="\
geonames 73c589112d876259f7dffa5d4a0764ff99df1f9aac23ba85a96b5cf16336aee2
linkedgeodata c13e0594707d28fa2d0c9da9819991ed71dd4700f9e7049126278d2d0fb1aefd
gag f3340ee5391052cb2fa6ec6993c06c2dc7fb796ff7b782ad24cb6beb2b8933f4
dbpedia 170e591aeec13fdde69ce98831d2159ec60becac901d1fae0ccd82363766a845
hotspots 38e2895e116882f323f480ddbec89e7bbe599195b592111fdce104302ebd676f
corine c21f0e5cdbfa51e9e31a33ae90cf0cf2558b94e9d8c540a48285c3f97507fd46"
# The merged corpus: 2 065 155 triples with 123 842 wktLiterals.
MERGED_SHA256_EXPECTED="011001784c6037380324811ab6b4d59326a43b356b5bdecd2283c6bee20164da"

CACHE="${GEOGRAPHICA_CACHE_DIR:-/tmp/geographica}"
FETCH="${GEO_FETCH_GEOGRAPHICA:-1}"
OUT="$CACHE/geographica.nt"
mkdir -p "$CACHE"

log() { printf '[geographica] %s\n' "$*" >&2; }

# Deterministic + verified: reuse the cached corpus only if its pin matches.
if [ -s "$OUT" ]; then
  got="$(sha256sum "$OUT" | cut -d' ' -f1)"
  if [ "$got" = "$MERGED_SHA256_EXPECTED" ]; then
    echo "$OUT"
    exit 0
  fi
  log "cached corpus sha256 mismatch (got $got); rebuilding"
  rm -f "$OUT"
fi

fetch_verify() { # <name.tar.xz> <sha256>
  local tarball="$CACHE/$1" want="$2" got
  if [ ! -s "$tarball" ]; then
    if [ "$FETCH" != 1 ]; then
      log "ERROR: $tarball absent and GEO_FETCH_GEOGRAPHICA=0"
      return 1
    fi
    log "downloading $BASE_URL/$1 (gather-only, /tmp)"
    if ! curl -fsSL --retry 2 -o "$tarball.tmp" "$BASE_URL/$1"; then
      rm -f "$tarball.tmp"
      log "ERROR: download failed: $BASE_URL/$1"
      return 1
    fi
    mv "$tarball.tmp" "$tarball"
  fi
  got="$(sha256sum "$tarball" | cut -d' ' -f1)"
  if [ "$got" != "$want" ]; then
    log "ERROR: $1 sha256 mismatch: got $got want $want (upstream changed; re-pin deliberately or stop)"
    return 1
  fi
}

while read -r name sha; do
  fetch_verify "$name.tar.xz" "$sha"
done <<< "$SLICES"

log "extracting + normalising (strip the EPSG/4326 lon-lat anchor -> bare CRS84)"
# The anchor is matched with the quote that opens the literal, so that nothing
# else can match.
while read -r name _; do
  tar -xJOf "$CACHE/$name.tar.xz" "$name.nt"
done <<< "$SLICES" | sed 's|"<http://www.opengis.net/def/crs/EPSG/4326> |"|g' > "$OUT.tmp"

got="$(sha256sum "$OUT.tmp" | cut -d' ' -f1)"
if [ "$got" != "$MERGED_SHA256_EXPECTED" ]; then
  rm -f "$OUT.tmp"
  log "ERROR: merged corpus sha256 mismatch: got $got want $MERGED_SHA256_EXPECTED"
  exit 1
fi
mv "$OUT.tmp" "$OUT"
echo "$OUT"
