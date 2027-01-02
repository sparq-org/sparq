# Shared proof package support

Research grade and not externally audited. This directory owns the proof backend
settings, pinned dependency checks, CRS handling and offline test wrapper used by
the Node proof packages. The maintainer builds check dependency pins and
copy the runtime, CRS helper, offline wrapper and pin file into each package's
ignored `internal` directory. The query package checks both copies for drift.
Tarballs include the copies.
