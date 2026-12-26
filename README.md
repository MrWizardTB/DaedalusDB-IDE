# Daedalus DB 1.0.0

An IDE for databases, on the Daedalus Platform (like DataGrip). Free and open source, under the [MIT licence](LICENSE).

Building: `scripts/cargo-safe build -p daedalus-db` from this folder. It needs the Daedalus Platform next to it, in `../DaedalusPlatform`. The database drivers and Node.js come from `../DaedalusWeb/scripts/bundle`; then `scripts/bundle` puts the helper beside them.
