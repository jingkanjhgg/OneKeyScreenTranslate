# Add Windows Explorer version properties to the packaged, unsigned EXE.
# The file version and product version use the same version as Cargo.
[CmdletBinding()]
param([Parameter(Mandatory=$true)][string]$Executable)
$ErrorActionPreference = 'Stop'
$target = (Resolve-Path -LiteralPath $Executable).ProviderPath
$manifest = Join-Path (Split-Path -Parent $PSScriptRoot) 'Cargo.toml'
$match = Select-String -LiteralPath $manifest -Pattern '^version\s*=\s*"(\d+\.\d+\.\d+)"\s*$'
if (@($match).Count -ne 1) { throw 'Expected one three-part package version.' }
$versionText = $match.Matches[0].Groups[1].Value
if (-not ('Qiyuan.VersionResource' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.IO;
using System.Text;
using System.ComponentModel;
using System.Runtime.InteropServices;

namespace Qiyuan {
    public static class VersionResource {
        [DllImport("kernel32", CharSet=CharSet.Unicode, SetLastError=true)]
        static extern IntPtr BeginUpdateResource(string name, bool deleteExisting);
        [DllImport("kernel32", CharSet=CharSet.Unicode, SetLastError=true)]
        static extern bool UpdateResource(IntPtr h, IntPtr type, IntPtr id,
            ushort language, byte[] bytes, uint size);
        [DllImport("kernel32", CharSet=CharSet.Unicode, SetLastError=true)]
        static extern bool EndUpdateResource(IntPtr h, bool discard);

        // VERSIONINFO blocks are DWORD aligned, but string lengths count
        // UTF-16 code units. Binary values count bytes.
        static void Align(BinaryWriter w) {
            while ((w.BaseStream.Position & 3) != 0) w.Write((byte)0);
        }
        static byte[] Block(string key, bool text, byte[] value, params byte[][] children) {
            using (var stream = new MemoryStream())
            using (var w = new BinaryWriter(stream)) {
                w.Write((ushort)0);
                w.Write(checked((ushort)(text ? value.Length / 2 : value.Length)));
                w.Write((ushort)(text ? 1 : 0));
                w.Write(Encoding.Unicode.GetBytes(key + "\0"));
                Align(w);
                w.Write(value);
                foreach (var child in children) { Align(w); w.Write(child); }
                stream.Position = 0;
                w.Write(checked((ushort)stream.Length));
                return stream.ToArray();
            }
        }
        static byte[] Field(string key, string value) {
            return Block(key, true, Encoding.Unicode.GetBytes(value + "\0"));
        }
        static byte[] Build(string version) {
            var v = new Version(version);
            uint high = ((uint)checked((ushort)v.Major) << 16) | checked((ushort)v.Minor);
            uint low = (uint)checked((ushort)v.Build) << 16;
            uint[] fields = { 0xfeef04bd, 0x10000, high, low, high, low, 0x3f, 0, 0x40004, 1, 0, 0, 0 };
            var info = new byte[fields.Length * 4];
            Buffer.BlockCopy(fields, 0, info, 0, info.Length);
            var empty = new byte[0];
            const string name = "\u542f\u5143\u7ffb\u8bd1";
            var strings = Block("080404b0", true, empty,
                Field("ProductName", name), Field("FileDescription", name),
                Field("OriginalFilename", name + ".exe"), Field("InternalName", "OneKeyScreenTranslate"),
                Field("FileVersion", version), Field("ProductVersion", version));
            var language = Block("Translation", false, new byte[]{4,8,0xb0,4});
            return Block("VS_VERSION_INFO", false, info,
                Block("StringFileInfo", true, empty, strings), Block("VarFileInfo", true, empty, language));
        }
        public static void Write(string file, string version) {
            var bytes = Build(version);
            IntPtr h = BeginUpdateResource(file, false);
            if (h == IntPtr.Zero) throw new Win32Exception();
            if (!UpdateResource(h, (IntPtr)16, (IntPtr)1, 0x0804, bytes, (uint)bytes.Length)) {
                var error = new Win32Exception();
                EndUpdateResource(h, true);
                throw error;
            }
            if (!EndUpdateResource(h, false)) throw new Win32Exception();
        }
    }
}
'@
}
[Qiyuan.VersionResource]::Write($target, $versionText)
$info = [Diagnostics.FileVersionInfo]::GetVersionInfo($target)
if ($info.FileVersion -ne $versionText -or $info.ProductVersion -ne $versionText) {
    throw 'Packaged version mismatch.'
}
