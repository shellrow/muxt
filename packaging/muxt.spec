Name:           muxt
Version:        %{muxt_version}
Release:        1
Summary:        Native terminal workspace with tabs, split panes, SSH, and SFTP
License:        Apache-2.0
URL:            https://github.com/shellrow/muxt
Source0:        muxt.deb
Source1:        LICENSE
ExclusiveArch:  x86_64
Requires:       openssh-clients
# Dynamically loaded libraries are not visible to the ELF dependency generator.
Requires:       libwayland-client.so.0()(64bit)
Requires:       libEGL.so.1()(64bit)
Requires:       libvulkan.so.1()(64bit)

%description
A native terminal workspace with tabs, split panes, local terminals, SSH, and SFTP.

%install
mkdir -p "%{buildroot}"
dpkg-deb -x "%{SOURCE0}" "%{buildroot}"
install -Dm644 "%{SOURCE1}" "%{buildroot}%{_datadir}/licenses/%{name}/LICENSE"

%files
%{_bindir}/muxt
%{_datadir}/applications/muxt.desktop
%{_datadir}/icons/hicolor/*/apps/muxt.png
%license %{_datadir}/licenses/%{name}
