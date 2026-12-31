# In-memory only. No account, listener, policy or admin token is required.
# Run under Windows PowerShell 5.1 alongside the controller sources.
$ErrorActionPreference = 'Stop'
Add-Type -Path @("$PSScriptRoot\ChildDesktop.cs", "$PSScriptRoot\ManagedSeatController.cs") -ReferencedAssemblies System.Windows.Forms,System.Drawing,Microsoft.CSharp,System.Core,System.Security
$type = [Amaterasu.ManagedSeatController].Assembly.GetType('Amaterasu.SeatAccess', $true)
$edit = $type.GetMethod('Edit', [Reflection.BindingFlags]'Static,NonPublic')
$owner = [Security.Principal.SecurityIdentifier]::new('S-1-5-21-1-2-3-1001')
$other = [Security.Principal.SecurityIdentifier]::new('S-1-5-21-1-2-3-1002')
$sd = [Security.AccessControl.RawSecurityDescriptor]::new("D:(D;;0x20;;;$owner)(A;;0x1;;;$owner)(A;;0x121;;;S-1-5-32-555)")
function Edit-Seat($sid, $grant) { $edit.Invoke($null, @($sd.DiscretionaryAcl, $sid, $grant)) }
$before = $sd.GetSddlForm('All')
if (!(Edit-Seat $owner $true) -or (Edit-Seat $owner $true)) { throw 'Duplicate grant' }
if ($sd.DiscretionaryAcl[3].AccessMask -ne 0x121) { throw 'Unexpected access mask' }
if (!(Edit-Seat $other $true) -or !(Edit-Seat $owner $false)) { throw 'Overlapping grants' }
if ((Edit-Seat $owner $false) -or (Edit-Seat $other $true)) { throw 'Changed unrelated ACE' }
if (!(Edit-Seat $other $false) -or $before -ne $sd.GetSddlForm('All')) { throw 'Failed to preserve original ACL' }
'Passed concurrent, duplicate, deny and partial permission checks.'
