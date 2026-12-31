# Changelog entries

Each pull request puts its entry for the [changelog](../CHANGELOG.md) into a file of its own here.
Two pull requests that both add to `CHANGELOG.md` conflict as soon as one of them merges. Two new
files never do.

Name the file after the topic, such as `faster-json-ld-contexts.md`. It holds a subheading and one
or more entries below it, as they should appear in the changelog:

```markdown
### Changed

- **JSON-LD:** contexts given by URL are read once and used again for later documents. (#8006)
```

The subheadings are `### Added`, `### Changed`, `### Deprecated`, `### Removed`, `### Fixed` and
`### Security`. Write a link to a file of the repository as it works from this folder, for example
`[guide](../docs/release.md)`.

The [release preparation](../docs/release.md#2-changelog) copies the entries that the last version
did not have into `CHANGELOG.md`. The files stay here. Correct an entry in its file until its
version is tagged, and in `CHANGELOG.md` after that.

Has your branch already changed `CHANGELOG.md`? `scripts/merge/update_branch.py` merges main into
it and moves the entry here.
