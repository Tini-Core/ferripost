# Fonts

Built into the app by `crates/ferripost-app/src/type_scale.rs`. The Paper theme
uses them; all other themes use the system face only.

| Files | Source | Version | License |
| --- | --- | --- | --- |
| `Newsreader-*.ttf` | npm `@fontsource/newsreader` | 5.3.0 | SIL Open Font License 1.1, see `LICENSE-Newsreader.txt` |
| `IBMPlexMono-*.ttf` | npm `@fontsource/ibm-plex-mono` | 5.3.0 | SIL Open Font License 1.1, see `LICENSE-IBMPlexMono.txt` |

The npm packages only have web fonts. Each file here is the `latin` and the
`latin-ext` subset of one weight, unpacked and merged with
[fontTools](https://github.com/fonttools/fonttools) (`fontTools.merge`), with
the family, style and weight written to the name table.
