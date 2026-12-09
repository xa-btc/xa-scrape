param(
    [Parameter(Mandatory = $true)][string]$Executable,
    [string]$Icon
)
$ErrorActionPreference = 'Stop'
if (-not $Icon) { $Icon = Join-Path $PSScriptRoot '../assets/icons/windows/app.ico' }

# Map the PE as resource data. This also works for a running app and never starts it.
$iconVerifierSource = @"
using System;
using System.ComponentModel;
using System.IO;
using System.Collections.Generic;
using System.Runtime.InteropServices;

public static class WindowsIconCheck {
    private delegate bool ResourceName(IntPtr module, IntPtr type, IntPtr name, IntPtr param);
    [DllImport("kernel32", CharSet=CharSet.Unicode, SetLastError=true)]
    private static extern IntPtr LoadLibraryExW(string path, IntPtr file, uint flags);
    [DllImport("kernel32", SetLastError=true)] private static extern bool FreeLibrary(IntPtr module);
    [DllImport("kernel32", SetLastError=true)] private static extern bool EnumResourceNamesW(IntPtr module, IntPtr type, ResourceName visit, IntPtr param);
    [DllImport("kernel32", SetLastError=true)] private static extern IntPtr FindResourceW(IntPtr module, IntPtr name, IntPtr type);
    [DllImport("kernel32", SetLastError=true)] private static extern uint SizeofResource(IntPtr module, IntPtr resource);
    [DllImport("kernel32")] private static extern IntPtr LoadResource(IntPtr module, IntPtr resource);
    [DllImport("kernel32")] private static extern IntPtr LockResource(IntPtr resource);

    private static byte[] Resource(IntPtr module, IntPtr name, int type) {
        IntPtr resource = FindResourceW(module, name, (IntPtr)type);
        if (resource == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error());
        uint length = SizeofResource(module, resource);
        IntPtr data = LockResource(LoadResource(module, resource));
        if (data == IntPtr.Zero || length == 0) throw new InvalidDataException("Empty icon resource");
        byte[] bytes = new byte[checked((int)length)];
        Marshal.Copy(data, bytes, 0, bytes.Length);
        return bytes;
    }

    private static int Count(byte[] bytes, int stride) {
        if (bytes.Length < 6 || BitConverter.ToUInt32(bytes, 0) != 65536)
            throw new InvalidDataException("Invalid icon directory");
        int count = BitConverter.ToUInt16(bytes, 4);
        if (bytes.Length < 6 + count * stride) throw new InvalidDataException("Truncated icon directory");
        return count;
    }

    public static void Verify(string executable, string icon) {
        byte[] expected = File.ReadAllBytes(icon);
        var sizes = new HashSet<int>(new int[]{16,20,24,30,32,36,40,48,60,64,72,80,96,128,256});
        var entries = new Dictionary<int, int>();
        int count = Count(expected, 16);
        if (count != sizes.Count) throw new InvalidDataException("Expected 15 Windows icon frames");
        for (int i = 0; i < count; ++i) {
            int e = 6 + i * 16, size = expected[e] == 0 ? 256 : expected[e];
            if (expected[e] != expected[e+1] || !sizes.Remove(size)) throw new InvalidDataException("Unexpected icon dimensions");
            entries.Add(size, e);
        }
        IntPtr module = LoadLibraryExW(executable, IntPtr.Zero, 0x22);
        if (module == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error());
        try {
            byte[] group = null;
            // Names may be strings. Read the first group while its name pointer is valid.
            EnumResourceNamesW(module, (IntPtr)14, delegate(IntPtr m, IntPtr t, IntPtr n, IntPtr p) {
                group = Resource(m, n, 14);
                return false;
            }, IntPtr.Zero);
            if (group == null || Count(group, 14) != count) throw new InvalidDataException("Executable has a missing or stale icon group");
            for (int i = 0; i < count; ++i) {
                int g = 6 + i * 14, size = group[g] == 0 ? 256 : group[g], e;
                if (!entries.TryGetValue(size, out e)) throw new InvalidDataException("Unexpected embedded frame");
                entries.Remove(size);
                for (int j = 0; j < 12; ++j)
                    if (group[g+j] != expected[e+j]) throw new InvalidDataException("Incorrect embedded icon metadata at " + size + " px");
                byte[] data = Resource(module, (IntPtr)BitConverter.ToUInt16(group, g+12), 3);
                uint offset = BitConverter.ToUInt32(expected, e+12);
                if (data.Length != BitConverter.ToUInt32(expected,e+8) || (long)offset+data.Length > expected.Length)
                    throw new InvalidDataException("Invalid frame length at " + size + " px");
                for (int j = 0; j < data.Length; ++j)
                    if (expected[offset+j] != data[j]) throw new InvalidDataException("Different embedded artwork at " + size + " px");
            }
        } finally { FreeLibrary(module); }
    }
}
"@

# This helper uses framework assemblies only. MSBuild's native LIB directories
# may include uninstalled optional SDKs that Windows PowerShell's C# compiler rejects.
$nativeLibraryPath = $env:LIB
try {
    $env:LIB = $null
    Add-Type -TypeDefinition $iconVerifierSource
} finally {
    $env:LIB = $nativeLibraryPath
}

[WindowsIconCheck]::Verify((Resolve-Path -LiteralPath $Executable).Path, (Resolve-Path -LiteralPath $Icon).Path)
Write-Output "Verified all 15 embedded Windows icon frames in $Executable."

