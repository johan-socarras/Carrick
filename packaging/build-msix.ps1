# Builds Carrick's package for the Microsoft Store into <target>\dist\:
#   pwsh -File packaging\build-msix.ps1 [-SkipBuild] [-TestSign]
# Needs Rust and Python 3 with Pillow. The package is written by the packager
# that comes with Windows, so the Windows SDK is not needed. The Store signs
# it: it is uploaded without a signature. -TestSign signs it with a made-up
# certificate, to install it on a computer that trusts the .cer left beside it;
# only for that is signtool needed: from the Windows SDK, or -SignTool <path>.
# The programs are built apart (target\store), with the feature `store`.
param([switch]$SkipBuild, [switch]$TestSign, [string]$SignTool)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$here = Join-Path $PSScriptRoot 'msix'
$version = (Get-Content -Raw (Join-Path $here 'version.txt')).Trim()
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "version.txt is not a version: $version" }
$id = Import-PowerShellDataFile (Join-Path $here 'identity.psd1')
Push-Location $repo
try {
    $target = (cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).target_directory
    $store = Join-Path $target 'store'
    if (-not $SkipBuild) {
        cargo build --release --locked --target-dir $store -p carrick -p carrick-gui --features carrick/store,carrick-gui/store
        if ($LASTEXITCODE) { throw 'cargo build failed' }
    }
} finally { Pop-Location }
$bin = Join-Path $store 'release'
$dist = Join-Path $target 'dist'
$layout = Join-Path $store 'package'
if (Test-Path $layout) { Remove-Item -Recurse -Force $layout }
New-Item -ItemType Directory -Force $layout, $dist | Out-Null

foreach ($exe in 'carrick.exe', 'carrick-gui.exe') { Copy-Item (Join-Path $bin $exe) $layout }
# Nothing in this copy may know where the releases are.
foreach ($exe in Get-ChildItem $layout -Filter *.exe) {
    if ([Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($exe.FullName)) -match 'api\.github\.com|releases/latest') { throw "$($exe.Name) can look for updates: it was not built for the Store" }
}
Copy-Item (Join-Path $repo 'LICENSE-MIT'), (Join-Path $repo 'LICENSE-APACHE') $layout
python (Join-Path $PSScriptRoot 'third_party.py') (Join-Path $layout 'THIRD-PARTY-LICENSES.txt'); if ($LASTEXITCODE) { throw 'third_party.py failed' }
python (Join-Path $here 'assets.py') (Join-Path $layout 'Assets'); if ($LASTEXITCODE) { throw 'assets.py failed' }
$manifest = Get-Content -Raw (Join-Path $here 'AppxManifest.xml')
foreach ($pair in @{ NAME = $id.Name; PUBLISHER = $id.Publisher; PUBLISHERDISPLAYNAME = $id.PublisherDisplayName; VERSION = "$version.0" }.GetEnumerator()) {
    $manifest = $manifest.Replace("@$($pair.Key)@", [Security.SecurityElement]::Escape($pair.Value))
}
$manifestPath = Join-Path $layout 'AppxManifest.xml'
[IO.File]::WriteAllText($manifestPath, $manifest)

Add-Type -TypeDefinition @'
using System; using System.IO; using System.Runtime.InteropServices; using System.Runtime.InteropServices.ComTypes;
[StructLayout(LayoutKind.Sequential)] public struct AppxSettings { public int ForceZip32; public IntPtr HashMethod; }
[ComImport, Guid("9099e33b-246f-41e4-881a-008eb613f858"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IAppxPackageWriter {
    void AddPayloadFile([MarshalAs(UnmanagedType.LPWStr)] string name, [MarshalAs(UnmanagedType.LPWStr)] string type, int compression, IStream content);
    void Close(IStream manifest);
}
[ComImport, Guid("beb94909-e451-438b-b5a7-d79e767b75d8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IAppxFactory { void CreatePackageWriter(IStream output, ref AppxSettings settings, out IAppxPackageWriter writer); }
public static class Packager {
    [DllImport("shlwapi.dll", CharSet = CharSet.Unicode, PreserveSig = false)] static extern void SHCreateStreamOnFileEx(string file, uint mode, uint attributes, bool create, IntPtr template, out IStream stream);
    [DllImport("urlmon.dll", CharSet = CharSet.Unicode, PreserveSig = false)] static extern void CreateUri(string uri, uint flags, IntPtr reserved, out IntPtr result);
    static IStream Open(string path, bool write) { IStream s; SHCreateStreamOnFileEx(path, write ? 0x1011u : 0x20u, 0x80, write, IntPtr.Zero, out s); return s; }
    public static void Pack(string folder, string output) {
        var factory = (IAppxFactory)Activator.CreateInstance(Type.GetTypeFromCLSID(new Guid("5842a140-ff9f-4166-8f5c-62f5b7b0c781")));
        var settings = new AppxSettings { ForceZip32 = 1 };
        CreateUri("http://www.w3.org/2001/04/xmlenc#sha256", 0, IntPtr.Zero, out settings.HashMethod);
        IStream file = Open(output, true); IAppxPackageWriter writer;
        factory.CreatePackageWriter(file, ref settings, out writer);
        foreach (var path in Directory.GetFiles(folder, "*", SearchOption.AllDirectories)) {
            var name = path.Substring(folder.Length).TrimStart('\\');
            if (name == "AppxManifest.xml") continue;
            var type = name.EndsWith(".png") ? "image/png" : name.EndsWith(".exe") ? "application/x-msdownload" : "text/plain";
            IStream content = Open(path, false); writer.AddPayloadFile(name, type, name.EndsWith(".png") ? 0 : 1, content); Marshal.FinalReleaseComObject(content);
        }
        IStream manifest = Open(Path.Combine(folder, "AppxManifest.xml"), false);
        writer.Close(manifest);
        Marshal.FinalReleaseComObject(manifest); Marshal.FinalReleaseComObject(writer); Marshal.FinalReleaseComObject(file); Marshal.Release(settings.HashMethod);
    }
}
'@
$msix = Join-Path $dist "carrick-$version-store.msix"
Remove-Item $msix, "$msix.cer" -ErrorAction SilentlyContinue
[Packager]::Pack($layout, $msix)

if ($TestSign) {
    $tool = if ($SignTool) { Get-Item $SignTool } else { Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" -ErrorAction SilentlyContinue | Select-Object -Last 1 }
    if (-not $tool) { throw "$msix is built, but not signed: signtool.exe is not here (Windows SDK, 'Windows SDK Signing Tools')" }
    # Its private key goes as soon as it has signed: nobody can sign with it again.
    $cert = New-SelfSignedCertificate -Type Custom -Subject $id.Publisher -KeyUsage DigitalSignature -KeyExportPolicy NonExportable -FriendlyName 'Carrick package, test only' `
        -NotAfter (Get-Date).AddMonths(3) -CertStoreLocation Cert:\CurrentUser\My -TextExtension '2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}'
    try {
        & $tool.FullName sign /fd SHA256 /sha1 $cert.Thumbprint $msix
        if ($LASTEXITCODE) { throw 'signing failed' }
        Export-Certificate -Cert $cert -FilePath "$msix.cer" | Out-Null
    } finally { Remove-Item "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey }
}
Get-Item $msix, "$msix.cer" -ErrorAction SilentlyContinue
