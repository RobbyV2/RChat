Name: rchat-cli
Version: %{cli_version}
Release: 1
Summary: Command-line client and server for RChat
License: MIT
Requires: ca-certificates

# Ship the exact release binary and the already compressed manual pages.
%global __os_install_post %{nil}
%global _build_id_links none

%description
Use RChat from a terminal or run an RChat instance.

%install
cp -a "%{_sourcedir}/usr" "%{buildroot}/"

%files
/usr/bin/rchat-cli
%license /usr/share/doc/rchat-cli/copyright
%doc /usr/share/doc/rchat-cli/README.txt
/usr/share/bash-completion/completions/rchat-cli
/usr/share/zsh/site-functions/_rchat-cli
/usr/share/fish/vendor_completions.d/rchat-cli.fish
/usr/share/man/man1/rchat-cli*.1.gz
