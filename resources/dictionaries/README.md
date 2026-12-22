# Hunspell dictionaries

Used by the spell check of the mail editor
(`crates/ferripost-app/src/composer/spell.rs`). The app bundle carries them as
separate files in `Contents/Resources/dictionaries`.

| Files | Source | Version | License |
| --- | --- | --- | --- |
| `de.aff` / `de.dic` | [wooorm/dictionaries](https://github.com/wooorm/dictionaries) `dictionary-de` (igerman98, de_DE) | 3.0.0 | GPL-2.0 OR GPL-3.0, see `LICENSE-de.txt` |
| `en.aff` / `en.dic` | [wooorm/dictionaries](https://github.com/wooorm/dictionaries) `dictionary-en` (SCOWL, en_US) | 4.0.0 | MIT AND BSD, see `LICENSE-en.txt` |

To update them, copy `index.aff` and `index.dic` from the npm packages
`dictionary-de` and `dictionary-en` and change this table.
