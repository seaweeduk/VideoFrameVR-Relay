# Use an x64 developer shell so the desktop build can run the SDK's rc.exe.
$vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" `
    -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (!$vs) { throw 'Install the Visual Studio C++ build tools.' }
& "$vs\Common7\Tools\Launch-VsDevShell.ps1" -Arch amd64 -HostArch amd64 -SkipAutomaticLocation

# Use native Perl for OpenSSL's MSVC build. Git's Perl expects Unix paths.
if (Test-Path 'C:\Strawberry\perl\bin\perl.exe') {
    $env:OPENSSL_SRC_PERL = 'C:\Strawberry\perl\bin\perl.exe'
}

$archive = "$env:RUNNER_TEMP\nasm.zip"
Invoke-WebRequest https://www.nasm.us/pub/nasm/releasebuilds/3.01/win64/nasm-3.01-win64.zip -OutFile $archive
if ((Get-FileHash $archive).Hash -ne 'e0ba5157007abc7b1a65118a96657a961ddf55f7e3f632ee035366dfce039ca4') {
    throw 'NASM 3.01 failed the SHA-256 check.'
}
Expand-Archive $archive -DestinationPath $env:RUNNER_TEMP
$env:PATH = "$env:RUNNER_TEMP\nasm-3.01;$env:PATH"
