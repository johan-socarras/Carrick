# Carrick's rules in Windows Firewall, run by the installer and the uninstaller.
#
# Without a rule that lets Carrick take connections in, Windows asks the first
# time it runs. If that question is turned down (Cancel, or no administrator
# rights), or answered for one kind of network only, Windows writes a rule that
# blocks Carrick, and copies between two computers on the same network go
# through the relay, slowly. So the installer, once and with the person's
# consent, takes away the rules that block Carrick's own programs and lets them
# take UDP in (what Carrick's direct connections use) on any kind of network.
# Carrick only talks to whoever has the code, so this lets no one else in.
#
#   powershell -File firewall.ps1 -Action <Check|Allow|Has|Remove> -Dir <install folder>
#
# Check   exit 0 if Carrick's rules are there and nothing blocks it, 1 if not.
#         Needs no administrator rights.
# Allow   takes away the rules that block carrick-gui.exe and carrick.exe in
#         -Dir, and adds Carrick's own. Needs administrator rights.
# Has     exit 0 if Carrick's own rules for -Dir are there, 1 if not.
# Remove  takes away Carrick's own rules for -Dir. Needs administrator rights.
#
# Only rules for the two programs in -Dir are touched; rules that Windows wrote
# to allow them are left alone. Runs on Windows PowerShell 5.1.
param(
    [Parameter(Mandatory)][ValidateSet('Check', 'Allow', 'Has', 'Remove')][string]$Action,
    [Parameter(Mandatory)][string]$Dir
)
$ErrorActionPreference = 'Stop'
$group = 'Carrick'
$programs = 'carrick-gui.exe', 'carrick.exe' | ForEach-Object { [IO.Path]::GetFullPath((Join-Path $Dir $_)) }

# Rules keep the path as written, sometimes with %variables% and in any case.
function Test-Ours([string]$program) {
    if (-not $program) { return $false }
    $full = [Environment]::ExpandEnvironmentVariables($program)
    foreach ($p in $programs) { if ($full -ieq $p) { return $true } }
    $false
}

# Every rule for one of the two programs, with the program it is for. One
# query for the filters and one for their rules: a computer can have hundreds.
function Get-Rules {
    $for = @{}
    foreach ($filter in Get-NetFirewallApplicationFilter) {
        if (Test-Ours $filter.Program) { $for[$filter.InstanceID] = [Environment]::ExpandEnvironmentVariables($filter.Program) }
    }
    if ($for.Count -eq 0) { return }
    foreach ($rule in Get-NetFirewallRule -Name ([string[]]$for.Keys) -ErrorAction SilentlyContinue) {
        $rule | Add-Member -NotePropertyName CarrickProgram -NotePropertyValue $for[$rule.Name] -PassThru
    }
}

function Get-Own { @(Get-Rules | Where-Object { $_.Group -eq $group -and "$($_.Enabled)" -eq 'True' -and "$($_.Direction)" -eq 'Inbound' -and "$($_.Action)" -eq 'Allow' }) }

function Test-Ready {
    $rules = @(Get-Rules)
    $own = $rules | Where-Object { $_.Group -eq $group -and "$($_.Enabled)" -eq 'True' -and "$($_.Direction)" -eq 'Inbound' -and "$($_.Action)" -eq 'Allow' }
    $blocking = $rules | Where-Object { "$($_.Enabled)" -eq 'True' -and "$($_.Action)" -eq 'Block' }
    foreach ($p in $programs) {
        if (-not ($own | Where-Object { $_.CarrickProgram -ieq $p })) { return $false }
    }
    @($blocking).Count -eq 0
}

switch ($Action) {
    'Check' { if (Test-Ready) { exit 0 } else { exit 1 } }
    'Has' { if ((Get-Own).Count -gt 0) { exit 0 } else { exit 1 } }
    'Allow' {
        # The computer's own rules only: rules from group policy are not seen
        # here, and an administrator's policy is theirs to change.
        Get-Rules | Where-Object { "$($_.Action)" -eq 'Block' } | Remove-NetFirewallRule
        Get-Rules | Where-Object { $_.Group -eq $group } | Remove-NetFirewallRule
        foreach ($p in $programs) {
            $name = Split-Path -Leaf $p
            New-NetFirewallRule -DisplayName "Carrick ($name)" -Group $group -Description 'Lets Carrick take direct connections from the computer it copies with, so copies do not go through the relay. Added by the Carrick installer; taken away when Carrick is uninstalled.' `
                -Direction Inbound -Action Allow -Protocol UDP -Program $p -Profile Any | Out-Null
        }
        if (Test-Ready) { exit 0 } else { exit 1 }
    }
    'Remove' {
        Get-Rules | Where-Object { $_.Group -eq $group } | Remove-NetFirewallRule
        exit 0
    }
}
