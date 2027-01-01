# Windows PowerShell 5.1. Use a disposable test key, never the real policy path.
$ErrorActionPreference = 'Stop'
Add-Type -Path @("$PSScriptRoot\ChildDesktop.cs", "$PSScriptRoot\ManagedSeatController.cs") -ReferencedAssemblies System.Windows.Forms,System.Drawing,Microsoft.CSharp,System.Core,System.Security
$configure = [Amaterasu.ManagedSeatController].GetMethod('ConfigureFirstRun', [Reflection.BindingFlags]'Static,NonPublic')
$path = 'Software\StreamingHost-ProfileTest-' + [guid]::NewGuid()
$root = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($path)
try {
    $configure.Invoke($null, @($root))
    $key = $root.OpenSubKey('Software\Policies\Microsoft\Windows\OOBE', $true)
    try {
        $name = 'DisablePrivacyExperience'
        if ($key.GetValue($name) -ne 1 -or $key.GetValueKind($name) -ne 'DWord' -or $key.ValueCount -ne 1) { throw 'Missing or unexpected policy' }
        $key.SetValue($name, 0)
        $configure.Invoke($null, @($root))
        if ($key.GetValue($name) -ne 0) { throw 'Explicit policy overwritten' }
    } finally { $key.Dispose() }
    'Passed first-run policy and explicit override tests.'
} finally {
    $root.Dispose()
    [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree($path)
}
