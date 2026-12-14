Name:           chron
Version:        0.1.0
Release:        8%{?dist}
Summary:        Local-first time tracker for Linux

# Chron, AppStream metadata and code bundled in the Linux binary.
License:        MIT AND CC0-1.0 AND Apache-2.0 AND BSD-2-Clause-Views AND BSD-3-Clause AND CDLA-Permissive-2.0 AND ISC AND Unicode-3.0 AND Zlib AND blessing
URL:            https://github.com/ghost-circuit/chron
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  gcc
BuildRequires:  openssl-devel
BuildRequires:  systemd-rpm-macros
Requires:       systemd
Requires:       xdg-utils
Recommends:     gnome-keyring

# SQLCipher and SQLite are statically bundled. OpenSSL is linked dynamically.
Provides:       bundled(sqlite) = 3.54.1
Provides:       bundled(sqlcipher) = 4.20.0

%description
Chron is a Rust time tracker that keeps time entries and projects in a local
SQLite database and provides a browser interface launched from the desktop.

%prep
%autosetup -n %{name}-%{version}

%build
cargo build --frozen --offline --release

%check
cargo test --frozen --offline --all-targets
for notice in "Dmitry Vyukov" "The views and conclusions" "Rafael Fernández López" "Daniel McCarney" \
              "2008-2024, ZETETIC LLC" "2008, ZETETIC LLC" "2008 - 2013, ZETETIC LLC"; do
    grep -Fq "$notice" THIRD-PARTY-NOTICES.txt || exit 1
done

%install
install -Dpm0755 target/release/chron %{buildroot}%{_bindir}/chron
install -Dpm0644 packaging/chron.desktop %{buildroot}%{_datadir}/applications/chron.desktop
install -Dpm0644 packaging/chron.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/chron.svg
install -Dpm0644 packaging/chron.metainfo.xml %{buildroot}%{_datadir}/metainfo/chron.metainfo.xml
install -Dpm0644 packaging/chron.service %{buildroot}%{_userunitdir}/chron.service

%post
%systemd_user_post chron.service

%preun
%systemd_user_preun chron.service

%postun
%systemd_user_postun_with_restart chron.service

%files
%license LICENSE THIRD-PARTY-NOTICES.txt
%doc README.md AGENTS.md CHANGELOG.md CONTRIBUTING.md SECURITY.md docs
%{_bindir}/chron
%{_datadir}/applications/chron.desktop
%{_datadir}/icons/hicolor/scalable/apps/chron.svg
%{_datadir}/metainfo/chron.metainfo.xml
%{_userunitdir}/chron.service

%changelog
* Mon Dec 14 2026 ghost-circuit <110732360+ghost-circuit@users.noreply.github.com> - 0.1.0-8
- Include third-party notices and illustrated documentation

* Mon Dec 14 2026 Codex <noreply@openai.com> - 0.1.0-7
- Allow users to start Chron automatically at graphical login

* Thu Dec 10 2026 Codex <noreply@openai.com> - 0.1.0-6
- Encrypt local databases with SQLCipher

* Thu Dec 10 2026 Codex <noreply@openai.com> - 0.1.0-5
- Add optional weekly Telegram time recaps

* Thu Dec 10 2026 Codex <noreply@openai.com> - 0.1.0-4
- Restart the running Chron user service on upgrade and reinstall

* Wed Dec 09 2026 Codex <noreply@openai.com> - 0.1.0-3
- Render Reports on the server and bundle htmx for offline use

* Wed Dec 09 2026 Codex <noreply@openai.com> - 0.1.0-2
- Update bundled SQLite to 3.54.1

* Wed Dec 09 2026 Codex <noreply@openai.com> - 0.1.0-1
- Initial Fedora package
