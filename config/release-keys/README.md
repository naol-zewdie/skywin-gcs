# Trusted release keys

Put the public key of each release signer here as a `.pub` file (made with
`skywin-release keygen`). `skywin-core update install` installs a package only if its manifest
is signed by one of these keys (SE-05). The private key stays in CI's secret store
(`SKYWIN_RELEASE_KEY`) or offline; it is never put on a station or committed.

To retire a key, delete its `.pub` file here on every station.
