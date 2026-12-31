param([Parameter(Mandatory)][ValidateSet('Tsuki','Amaterasu')][string]$Product,
      [Parameter(Mandatory)][version]$Version, [Parameter(Mandatory)][string]$Compiler,
      [string]$Destination, [switch]$LiveTest)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$framework = "$env:windir\Microsoft.NET\Framework64\v4.0.30319"
$options = @('/nologo','/deterministic+','/debug-','/optimize+','/platform:x64','/utf8output','/codepage:65001','/langversion:7.3')
foreach ($lib in 'System','System.Core','System.Runtime.Serialization','System.Windows.Forms','System.Xml','System.Drawing') {
    $options += "/r:$framework\$lib.dll"
}
$identity = Join-Path (Get-Location) 'Distribution.g.cs'
"namespace Streaming.Distribution { internal static class Distribution { public const string Product = `"$Product`", Version = `"$Version`"; } }" | Set-Content -Encoding ASCII $identity
$options += @($identity, "$here\InstallerUpdates.cs")
& $Compiler @options /target:exe /main:Streaming.Distribution.InstallerTests /out:InstallerTests.exe "$here\InstallerTests.cs"
if ($LASTEXITCODE) { throw 'Updater test build failed' }
if ($LiveTest) { & .\InstallerTests.exe --live } else { & .\InstallerTests.exe }
if ($LASTEXITCODE) { throw 'Updater tests failed' }
if ($Destination) {
    & $Compiler @options /target:winexe "/out:$Destination"
    if ($LASTEXITCODE) { throw 'Updater build failed' }
}
