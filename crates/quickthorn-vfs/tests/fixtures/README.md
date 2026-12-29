# Archive test fixtures

| File | Source | Notes |
| ---- | ------ | ----- |
| `version.rar` | [`unrar` 0.5.8](https://crates.io/crates/unrar/0.5.8) test data (`data/version.rar`), [MIT license](version.rar.LICENSE) | Tiny RAR4 with member `VERSION` / payload `unrar-0.4.0`. Used only when building `quickthorn-vfs` with `--features unrar`. |

The `zip-zipcrypto.zip`, `zip-aes128.zip`, `zip-aes192.zip`, and
`zip-aes256.zip` fixtures were created and tested with 7-Zip 25.01. Each holds
`member.txt` with the ASCII line `Quickthorn ZIP interoperability fixture.` followed by
LF. The synthetic password is `quickthorn-fixture`. The ZipCrypto fixture uses Store
(`-mx=0`). Python's `zipfile` independently confirmed that `wrong-fixture-797`
passes its ZipCrypto header check and then fails CRC for this exact fixture.

The 7z fixtures were created and tested with 7-Zip 25.01. Their synthetic
password is `quickthorn-fixtur\u{e9}` (the last character is U+00E9). Both
`7z-encrypted-members.7z` and `7z-encrypted-headers.7z` hold
`a-secret.txt` and `b-secret.txt` in one solid block. The contents are
`Quickthorn 7z reference member.` and `Second file in the solid block.`, each
followed by LF. The members-only fixture uses `-mhe=off -mhc=off`. The
header-encrypted fixture uses `-mhe=on`.

For `7z-mixed.7z`, add `a-secret.txt` with `-mhe=off -ms=off` and the
password, then add `plain.txt` with `-ms=off` and no password.
`plain.txt` contains `Unencrypted member.` followed by LF.
