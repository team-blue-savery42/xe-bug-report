// SPDX-License-Identifier: MIT
//! PowerShell scripts for the rows that need more than one native command.
//!
//! Every script is passed to `powershell.exe -Command` as one argument, so none contains a double
//! quote (command-line quoting could damage it) or ends in a backslash; strings use single
//! quotes. Each prints plain text and never fails the whole script when one query is missing.

/// The Khronos loader registry keys (OpenCL vendors, Vulkan drivers and layers; both registry
/// views and the current user) and the loader entries each present display adapter registers in
/// its class key (`OpenCLDriverName`, `VulkanDriverName`, `LevelZeroDriverPath` and their `Wow`
/// forms), with the target of each entry: the file version of a library, or the manifest's library
/// and its version. Current (DCH) drivers register only in the adapter key, so on most machines
/// the Khronos keys are absent and the adapter section is where the drivers are.
pub const KHRONOS_ICDS: &str = concat!(
    r"function Get-FileVer($p) { $f = Get-Item -LiteralPath $p -ErrorAction SilentlyContinue; ",
    r"if ($f) { 'file version ' + $f.VersionInfo.FileVersion + ', product version ' + $f.VersionInfo.ProductVersion } ",
    r"else { 'file not found' } }; ",
    r"function Describe($n) { $path = $n; ",
    r"if (-not [IO.Path]::IsPathRooted($n)) { $path = Join-Path (Join-Path $env:SystemRoot 'System32') $n }; ",
    r"$f = Get-Item -LiteralPath $path -ErrorAction SilentlyContinue; ",
    r"if ($null -eq $f) { '    ' + $path + ' not found'; return }; ",
    r"if ($f.Extension -eq '.dll') { '    ' + (Get-FileVer $path) } ",
    r"elseif ($f.Extension -eq '.json') { ",
    r"$j = $null; try { $j = Get-Content -LiteralPath $path -Raw | ConvertFrom-Json } catch { }; ",
    r"$entry = $null; if ($j.ICD) { $entry = $j.ICD } elseif ($j.layer) { $entry = $j.layer } ",
    r"elseif ($j.layers) { $entry = @($j.layers)[0] }; ",
    r"if ($entry) { ",
    r"'    name ' + $entry.name + ', api_version ' + $entry.api_version + ', implementation_version ' + $entry.implementation_version; ",
    r"$lib = $entry.library_path; ",
    r"if ($lib) { $full = $lib; ",
    r"if (-not [IO.Path]::IsPathRooted($lib)) { $full = Join-Path (Split-Path $path) $lib; ",
    r"if (-not (Test-Path -LiteralPath $full)) { $full = Join-Path (Join-Path $env:SystemRoot 'System32') $lib } }; ",
    r"'    library ' + $lib + ': ' + (Get-FileVer $full) } } } }; ",
    r"$keys = 'HKLM:\SOFTWARE\Khronos\OpenCL\Vendors', 'HKLM:\SOFTWARE\WOW6432Node\Khronos\OpenCL\Vendors', ",
    r"'HKLM:\SOFTWARE\Khronos\Vulkan\Drivers', 'HKLM:\SOFTWARE\WOW6432Node\Khronos\Vulkan\Drivers', ",
    r"'HKLM:\SOFTWARE\Khronos\Vulkan\ImplicitLayers', 'HKLM:\SOFTWARE\WOW6432Node\Khronos\Vulkan\ImplicitLayers', ",
    r"'HKLM:\SOFTWARE\Khronos\Vulkan\ExplicitLayers', 'HKLM:\SOFTWARE\WOW6432Node\Khronos\Vulkan\ExplicitLayers', ",
    r"'HKCU:\SOFTWARE\Khronos\Vulkan\Drivers', 'HKCU:\SOFTWARE\Khronos\Vulkan\ImplicitLayers', ",
    r"'HKCU:\SOFTWARE\Khronos\Vulkan\ExplicitLayers'; ",
    r"foreach ($k in $keys) { ",
    r"$item = Get-Item -Path $k -ErrorAction SilentlyContinue; ",
    r"if ($null -eq $item) { '[' + $k + '] not present'; continue }; ",
    r"'[' + $k + ']'; ",
    r"foreach ($n in $item.GetValueNames()) { ",
    r"'  ' + $n + ' = ' + $item.GetValue($n); ",
    r"if ($n -eq '') { continue }; ",
    r"Describe $n } }; ",
    r"$names = 'OpenCLDriverName', 'OpenCLDriverNameWow', 'VulkanDriverName', 'VulkanDriverNameWow', ",
    r"'LevelZeroDriverPath'; ",
    r"Get-PnpDevice -Class Display -PresentOnly -ErrorAction SilentlyContinue | ForEach-Object { ",
    r"$drv = (Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName 'DEVPKEY_Device_Driver' -ErrorAction SilentlyContinue).Data; ",
    r"if (-not $drv) { return }; ",
    r"$class = Get-ItemProperty -Path ('HKLM:\SYSTEM\CurrentControlSet\Control\Class\' + $drv) -ErrorAction SilentlyContinue; ",
    r"'[adapter ' + $_.FriendlyName + ', class key ' + $drv + ']'; $any = $false; ",
    r"foreach ($v in $names) { foreach ($p in @($class.$v)) { if (-not $p) { continue }; $any = $true; ",
    r"'  ' + $v + ' = ' + $p; Describe $p } }; ",
    r"if (-not $any) { '  no loader entries' } }"
);

/// The user-mode driver libraries (graphics, compute, media and loader libraries by name pattern)
/// in System32, SysWOW64 and the eight newest Intel driver packages of the driver store
/// (`iigd*` folders, where the display driver package keeps them), with file and product
/// versions, size and write time.
pub const UMD_VERSIONS: &str = concat!(
    r"$dirs = @((Join-Path $env:SystemRoot 'System32'), (Join-Path $env:SystemRoot 'SysWOW64')); ",
    r"Get-ChildItem -Path (Join-Path $env:SystemRoot 'System32\DriverStore\FileRepository') -Directory -Filter 'iigd*' ",
    r"-ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 8 | ",
    r"ForEach-Object { $dirs += $_.FullName }; ",
    r"$patterns = 'igd*.dll', 'igc*.dll', 'igvk*.dll', 'ze_*.dll', 'OpenCL.dll', 'vulkan-1.dll', ",
    r"'libmfx*.dll', 'mfx*.dll', 'libvpl*.dll'; ",
    r"foreach ($d in $dirs) { '[' + $d + ']'; ",
    r"foreach ($p in $patterns) { ",
    r"Get-ChildItem -Path (Join-Path $d $p) -ErrorAction SilentlyContinue | ForEach-Object { ",
    r"'  ' + $_.Name + ' ' + $_.VersionInfo.FileVersion + ' (product ' + $_.VersionInfo.ProductVersion + '), ' + ",
    r"$_.Length + ' bytes, ' + $_.LastWriteTimeUtc.ToString('o') } } }"
);

/// One sample (two readings a second apart, the second used) of the GPU engine utilisation and
/// GPU memory counters, only the non-zero ones, with the machine name left out of the counter
/// paths, then the names of the processes that appear in the instance names.
///
/// `Get-Counter` takes counter paths in the display language, so the English paths find nothing
/// on a localised Windows. The GPU counter sets are not in the `Perflib` name index (they come
/// from a manifest-based provider), so they cannot be translated through it; instead the same
/// counters are read from their WMI performance classes, whose class and property names do not
/// depend on the language. The classes are read twice, a second apart, because a formatted
/// utilisation needs two readings.
pub const GPU_COUNTERS: &str = concat!(
    r"$pids = @{}; ",
    r"$c = Get-Counter -Counter '\GPU Engine(*)\Utilization Percentage', '\GPU Adapter Memory(*)\Dedicated Usage', ",
    r"'\GPU Adapter Memory(*)\Shared Usage', '\GPU Process Memory(*)\Dedicated Usage', ",
    r"'\GPU Process Memory(*)\Shared Usage' -SampleInterval 1 -MaxSamples 2 -ErrorAction SilentlyContinue; ",
    r"if ($null -ne $c) { ",
    r"@($c)[-1].CounterSamples | Where-Object { $_.CookedValue -gt 0 } | ForEach-Object { ",
    r"($_.Path -replace '^\\\\[^\\]+', '') + ' = ' + [math]::Round($_.CookedValue, 2); ",
    r"if ($_.InstanceName -match 'pid_(\d+)_') { $pids[[int]$Matches[1]] = 1 } } } ",
    r"else { 'the English GPU counter paths found nothing (a localised Windows, or no GPU counters); ",
    r"reading the WMI performance classes instead'; ",
    r"$props = [ordered]@{ 'GPUEngine' = @('UtilizationPercentage'); ",
    r"'GPUAdapterMemory' = @('DedicatedUsage', 'SharedUsage'); 'GPUProcessMemory' = @('DedicatedUsage', 'SharedUsage') }; ",
    r"foreach ($k in $props.Keys) { ",
    r"$null = Get-CimInstance -ClassName ('Win32_PerfFormattedData_GPUPerformanceCounters_' + $k) -ErrorAction SilentlyContinue }; ",
    r"Start-Sleep -Seconds 1; ",
    r"foreach ($k in $props.Keys) { ",
    r"$rows = Get-CimInstance -ClassName ('Win32_PerfFormattedData_GPUPerformanceCounters_' + $k) -ErrorAction SilentlyContinue; ",
    r"if ($null -eq $rows) { 'Win32_PerfFormattedData_GPUPerformanceCounters_' + $k + ': not available'; continue }; ",
    r"foreach ($r in $rows) { foreach ($p in $props[$k]) { $v = [double]$r.$p; ",
    r"if ($v -gt 0) { $k + '(' + $r.Name + ')/' + $p + ' = ' + [math]::Round($v, 2); ",
    r"if ($r.Name -match 'pid_(\d+)_') { $pids[[int]$Matches[1]] = 1 } } } } } }; ",
    r"if ($pids.Count -gt 0) { '== processes =='; ",
    r"Get-Process -Id ([int[]]@($pids.Keys)) -ErrorAction SilentlyContinue | ForEach-Object { ",
    r"'pid ' + $_.Id + ' ' + $_.ProcessName } }"
);

/// The PCI Express link and the memory ranges of every present Intel PCI display adapter.
///
/// The script writes the current and maximum link speed and width from the PnP device properties,
/// the dedicated memory size the driver reports (`HardwareInformation.qwMemorySize` of the
/// adapter's class key) and the memory ranges Windows assigned to the device, largest first, with
/// a line on whether a range covers the whole dedicated memory (Resizable BAR active). Speeds are
/// the `DEVPKEY_PciDevice_*LinkSpeed` codes 1 to 6 (2.5 to 64 GT/s); widths are lane counts.
///
/// The ranges are the memory descriptors (`CmResourceTypeMemory` and `CmResourceTypeMemoryLarge`)
/// of the device's translated resource list under `HKLM\HARDWARE\RESOURCEMAP`, read with
/// `reg query` because .NET returns nothing for a `REG_RESOURCE_LIST` value. WMI
/// (`Win32_PnPAllocatedResource`) leaves out large memory descriptors, so a 32 GiB BAR is missing
/// there. A discrete Arc GPU sits behind a PCIe switch on its own card; Windows reports the link
/// from that switch to the GPU (2.5 GT/s x1) and no link for the switch ports, so the script says
/// so instead of letting the endpoint link pass for the slot link.
pub const PCIE_LINK: &str = concat!(
    r"$gts = @{1='2.5 GT/s'; 2='5 GT/s'; 3='8 GT/s'; 4='16 GT/s'; 5='32 GT/s'; 6='64 GT/s'}; ",
    r"function Prop($id, $key) { (Get-PnpDeviceProperty -InstanceId $id -KeyName $key -ErrorAction SilentlyContinue).Data }; ",
    r"function Speed($v) { if ($null -eq $v) { 'unknown' } elseif ($gts.ContainsKey([int]$v)) { $gts[[int]$v] } ",
    r"else { 'code ' + $v } }; ",
    r"function Size($b) { if ($b -ge 1GB) { [string][math]::Round($b / 1GB, 2) + ' GiB' } ",
    r"else { [string][math]::Round($b / 1MB, 2) + ' MiB' } }; ",
    r"function Ranges($id) { $pdo = Prop $id 'DEVPKEY_Device_PDOName'; if (-not $pdo) { return }; ",
    r"$line = reg query 'HKLM\HARDWARE\RESOURCEMAP\PnP Manager\PnpManager' /v ($pdo + '.Translated') 2>$null | ",
    r"Where-Object { $_ -match 'REG_RESOURCE_LIST' } | Select-Object -First 1; ",
    r"if (-not ($line -match 'REG_RESOURCE_LIST\s+([0-9A-Fa-f]+)')) { return }; $hex = $Matches[1]; ",
    r"$b = New-Object byte[] ($hex.Length / 2); ",
    r"for ($i = 0; $i -lt $b.Length; $i++) { $b[$i] = [Convert]::ToByte($hex.Substring($i * 2, 2), 16) }; ",
    r"try { $o = 4; $lists = [BitConverter]::ToUInt32($b, 0); ",
    r"for ($l = 0; $l -lt $lists; $l++) { $n = [BitConverter]::ToUInt32($b, $o + 12); $o += 16; ",
    r"for ($i = 0; $i -lt $n; $i++) { $d = $o; $o += 20; $t = $b[$d]; ",
    r"if ($t -ne 3 -and $t -ne 7) { continue }; ",
    r"$f = [BitConverter]::ToUInt16($b, $d + 2); $start = [BitConverter]::ToUInt64($b, $d + 4); ",
    r"$len = [uint64][BitConverter]::ToUInt32($b, $d + 12); ",
    r"if ($t -eq 7) { if ($f -band 0x200) { $len = [uint64]($len * 256) } elseif ($f -band 0x400) { $len = [uint64]($len * 65536) } ",
    r"elseif ($f -band 0x800) { $len = [uint64]($len * 4294967296) } }; ",
    r"if ($len -gt 0) { [pscustomobject]@{ Start = $start; End = [uint64]($start + $len - 1); Bytes = [double]$len } } } } } ",
    r"catch { } }; ",
    r"$found = 0; ",
    r"Get-PnpDevice -Class Display -PresentOnly -ErrorAction SilentlyContinue | ",
    r"Where-Object { $_.InstanceId -like 'PCI\VEN_8086*' } | ForEach-Object { ",
    r"$found++; $id = $_.InstanceId; ",
    r"'== ' + $_.FriendlyName + ' (' + $id + ') =='; ",
    r"$bus = Prop $id 'DEVPKEY_Device_BusNumber'; ",
    r"'bus number: ' + $bus; ",
    r"'link: current ' + (Speed (Prop $id 'DEVPKEY_PciDevice_CurrentLinkSpeed')) + ' x' + ",
    r"(Prop $id 'DEVPKEY_PciDevice_CurrentLinkWidth') + ', maximum ' + (Speed (Prop $id 'DEVPKEY_PciDevice_MaxLinkSpeed')) + ",
    r"' x' + (Prop $id 'DEVPKEY_PciDevice_MaxLinkWidth'); ",
    r"$parent = Prop $id 'DEVPKEY_Device_Parent'; ",
    r"if ($parent -like 'PCI\VEN_8086*' -and (Prop $parent 'DEVPKEY_PciDevice_DeviceType') -eq 10) { ",
    r"'link note: the GPU is behind the PCIe switch on its card (' + $parent + '); the link above is from that switch ",
    r"to the GPU, not the slot link, which Windows does not report' }; ",
    r"$drv = Prop $id 'DEVPKEY_Device_Driver'; $vram = $null; ",
    r"if ($drv) { $vram = (Get-ItemProperty -Path ('HKLM:\SYSTEM\CurrentControlSet\Control\Class\' + $drv) ",
    r"-ErrorAction SilentlyContinue).'HardwareInformation.qwMemorySize' }; ",
    r"if ($vram) { 'dedicated memory: ' + $vram + ' bytes (' + (Size ([double]$vram)) + ')' } ",
    r"else { 'dedicated memory: not reported' }; ",
    r"$ranges = @(Ranges $id | Sort-Object Bytes -Descending); ",
    r"if ($ranges.Count -eq 0) { 'memory ranges: none reported' } else { 'memory ranges:'; ",
    r"foreach ($r in $ranges) { '  0x' + $r.Start.ToString('x') + '-0x' + $r.End.ToString('x') + ' ' + (Size $r.Bytes) } }; ",
    r"if ($bus -eq 0) { 'resizable BAR: not applicable (integrated GPU on bus 0)' } ",
    r"elseif (-not $vram -or $ranges.Count -eq 0) { 'resizable BAR: unknown (dedicated memory or ranges not reported)' } ",
    r"elseif ($ranges[0].Bytes -ge [double]$vram) { 'resizable BAR: active (a range covers all dedicated memory)' } ",
    r"else { 'resizable BAR: not active (the largest range, ' + (Size $ranges[0].Bytes) + ', is smaller than dedicated memory)' }; ",
    r"'' }; ",
    r"if ($found -eq 0) { 'no present Intel PCI display adapter' }"
);

/// Intel packages installed for the current user (Appx name and version) and Intel entries in the
/// installed-programs registry (name and version only).
pub const INTEL_SOFTWARE: &str = concat!(
    r"'== Appx packages =='; ",
    r"Get-AppxPackage -Name '*Intel*' -ErrorAction SilentlyContinue | ForEach-Object { $_.Name + ' ' + $_.Version }; ",
    r"'== installed programs =='; ",
    r"Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*', ",
    r"'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*' -ErrorAction SilentlyContinue | ",
    r"Where-Object { $_.DisplayName -like '*Intel*' -or $_.DisplayName -like '*oneAPI*' } | ",
    r"ForEach-Object { $_.DisplayName + ' ' + $_.DisplayVersion } | Sort-Object -Unique"
);

/// Monitors from WMI: identification (manufacturer, product code, friendly name, year and week;
/// the serial number is never read), basic parameters, connection type and the legacy desktop
/// monitor class. The identification arrays are decoded from character codes.
pub const MONITORS: &str = concat!(
    r"$dec = { param($a) -join ([char[]]($a | Where-Object { $_ -ne 0 })) }; ",
    r"$tech = @{0='VGA'; 1='S-video'; 2='composite'; 3='component'; 4='DVI'; 5='HDMI'; 6='LVDS'; 8='D-Jpn'; ",
    r"9='SDI'; 10='DisplayPort'; 11='DisplayPort (embedded)'; 12='UDI'; 13='UDI (embedded)'; 14='SDTV dongle'; ",
    r"15='Miracast'; 16='indirect wired'}; ",
    r"'== WmiMonitorID =='; ",
    r"Get-CimInstance -Namespace 'root\wmi' -ClassName WmiMonitorID -ErrorAction SilentlyContinue | ForEach-Object { ",
    r"$_.InstanceName + ' | ' + (& $dec $_.ManufacturerName) + ' | ' + (& $dec $_.ProductCodeID) + ' | ' + ",
    r"(& $dec $_.UserFriendlyName) + ' | made ' + $_.YearOfManufacture + ' week ' + $_.WeekOfManufacture }; ",
    r"'== WmiMonitorBasicDisplayParams =='; ",
    r"Get-CimInstance -Namespace 'root\wmi' -ClassName WmiMonitorBasicDisplayParams -ErrorAction SilentlyContinue | ",
    r"ForEach-Object { $_.InstanceName + ' | active ' + $_.Active + ' | size cm ' + $_.MaxHorizontalImageSize + 'x' + ",
    r"$_.MaxVerticalImageSize + ' | digital input ' + $_.VideoInputType }; ",
    r"'== WmiMonitorConnectionParams =='; ",
    r"Get-CimInstance -Namespace 'root\wmi' -ClassName WmiMonitorConnectionParams -ErrorAction SilentlyContinue | ",
    r"ForEach-Object { $n = [int64]$_.VideoOutputTechnology; $name = 'technology ' + $n; ",
    r"if ($n -eq 2147483648) { $name = 'internal' } elseif ($n -eq 4294967295) { $name = 'other' } ",
    r"elseif ($n -ge 0 -and $n -le 16 -and $tech.ContainsKey([int]$n)) { $name = $tech[[int]$n] }; ",
    r"$_.InstanceName + ' | ' + $name }; ",
    r"'== Win32_DesktopMonitor =='; ",
    r"Get-CimInstance Win32_DesktopMonitor -ErrorAction SilentlyContinue | ",
    r"Format-List Name,MonitorType,MonitorManufacturer,ScreenWidth,ScreenHeight,PixelsPerXLogicalInch,Status"
);

/// Virtualization-based security and code integrity state (Device Guard WMI class) and whether a
/// hypervisor is present.
pub const ISOLATION: &str = concat!(
    r"'== Win32_DeviceGuard =='; ",
    r"$dg = Get-CimInstance -Namespace 'root\Microsoft\Windows\DeviceGuard' -ClassName Win32_DeviceGuard ",
    r"-ErrorAction SilentlyContinue; ",
    r"if ($dg) { $dg | Format-List AvailableSecurityProperties,",
    r"CodeIntegrityPolicyEnforcementStatus,RequiredSecurityProperties,SecurityServicesConfigured,",
    r"SecurityServicesRunning,UsermodeCodeIntegrityPolicyEnforcementStatus,VirtualizationBasedSecurityStatus,",
    r"SmmIsolationLevel } ",
    r"else { 'Win32_DeviceGuard returned nothing (it needs an elevated prompt, or this Windows has no VBS support)' }; ",
    r"'== Win32_ComputerSystem =='; ",
    r"Get-CimInstance Win32_ComputerSystem | Format-List Manufacturer,Model,HypervisorPresent"
);

/// The UTC time now, the local offset from UTC and the last boot time, for turning local event times
/// into UTC on the timeline. `realtime` keeps the line format of the Linux file.
pub const CLOCKS: &str = concat!(
    r"$now = [DateTime]::UtcNow; ",
    r"$off = [TimeZoneInfo]::Local.GetUtcOffset($now); ",
    r"$sign = if ($off -lt [TimeSpan]::Zero) { '-' } else { '+' }; ",
    r"'Clocks at collection: UTC now, the local offset from UTC and the last boot.'; ''; ",
    r"'realtime: ' + $now.ToString('yyyy-MM-ddTHH:mm:ss.ffffffZ'); ",
    r"'local offset: ' + $sign + $off.Duration().ToString('hh\:mm'); ",
    r"$os = Get-CimInstance Win32_OperatingSystem -ErrorAction SilentlyContinue; ",
    r"if ($os) { 'last boot: ' + $os.LastBootUpTime.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ') }"
);

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "scripts_tests.rs"]
mod tests;
