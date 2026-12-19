param(
    [Parameter(Mandatory = $true)][uint32]$TargetSession,
    [Parameter(Mandatory = $true)][string]$ResultPath
)

$ErrorActionPreference = 'Stop'

$source = @'
using System;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Text;

namespace WinMNG
{
    public static class SessionObjectsProbe
    {
        private const uint DaclSecurityInformation = 0x00000004;
        private const uint ReadControl = 0x00020000;
        private const uint WinstaReadAttributes = 0x00000002;
        private const uint DesktopReadObjects = 0x00000001;
        private const int UoiName = 2;
        private const int TokenUser = 1;
        private const int TokenGroups = 2;
        private const uint LogonIdGroup = 0xC0000000;

        [StructLayout(LayoutKind.Sequential)]
        private struct SidAndAttributes
        {
            public IntPtr Sid;
            public uint Attributes;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct TokenGroupsHeader
        {
            public uint Count;
            public SidAndAttributes First;
        }

        [DllImport("user32.dll", SetLastError = true)]
        private static extern IntPtr GetProcessWindowStation();

        [DllImport("user32.dll", SetLastError = true)]
        private static extern IntPtr GetThreadDesktop(uint threadId);

        [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern IntPtr OpenWindowStation(string name, bool inherit, uint desiredAccess);

        [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern IntPtr OpenDesktop(string name, uint flags, bool inherit, uint desiredAccess);

        [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool GetUserObjectInformation(IntPtr handle, int index, StringBuilder value, uint length, out uint needed);

        [DllImport("user32.dll", SetLastError = true)]
        private static extern bool GetUserObjectSecurity(IntPtr handle, ref uint information, [Out] byte[] descriptor, uint length, out uint needed);

        [DllImport("kernel32.dll")]
        private static extern uint GetCurrentThreadId();

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool CloseHandle(IntPtr handle);

        [DllImport("kernel32.dll")]
        private static extern IntPtr LocalFree(IntPtr memory);

        [DllImport("wtsapi32.dll", SetLastError = true)]
        private static extern bool WTSQueryUserToken(uint sessionId, out IntPtr token);

        [DllImport("advapi32.dll", SetLastError = true)]
        private static extern bool GetTokenInformation(IntPtr token, int informationClass, [Out] byte[] information, uint length, out uint needed);

        [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool ConvertSidToStringSid(IntPtr sid, out IntPtr text);

        public static string Inspect(uint sessionId)
        {
            var output = new StringBuilder();
            output.AppendLine("Target session: " + sessionId);

            IntPtr token = IntPtr.Zero;
            if (WTSQueryUserToken(sessionId, out token))
            {
                try
                {
                    output.AppendLine("Target WTS user token SIDs:");
                    output.AppendLine(TokenSids(token));
                }
                finally
                {
                    CloseHandle(token);
                }
            }
            else
            {
                output.AppendLine("WTSQueryUserToken failed: " + Marshal.GetLastWin32Error());
            }

            IntPtr station = GetProcessWindowStation();
            IntPtr desktop = GetThreadDesktop(GetCurrentThreadId());
            output.AppendLine("Current process window station: " + Describe(station));
            output.AppendLine("Current thread desktop: " + Describe(desktop));

            IntPtr openedStation = OpenWindowStation("WinSta0", false, ReadControl | WinstaReadAttributes);
            if (openedStation == IntPtr.Zero)
            {
                output.AppendLine("OpenWindowStation(WinSta0) failed: " + Marshal.GetLastWin32Error());
            }
            else
            {
                try { output.AppendLine("Opened WinSta0: " + Describe(openedStation)); }
                finally { CloseWindowStationHandle(openedStation); }
            }

            IntPtr openedDesktop = OpenDesktop("Default", 0, false, ReadControl | DesktopReadObjects);
            if (openedDesktop == IntPtr.Zero)
            {
                output.AppendLine("OpenDesktop(Default) failed: " + Marshal.GetLastWin32Error());
            }
            else
            {
                try { output.AppendLine("Opened Default desktop: " + Describe(openedDesktop)); }
                finally { CloseDesktopHandle(openedDesktop); }
            }

            return output.ToString();
        }

        private static string Describe(IntPtr handle)
        {
            if (handle == IntPtr.Zero) return "unavailable";
            string name = Name(handle);
            string sddl = Dacl(handle);
            return name + " DACL=" + sddl;
        }

        private static string Name(IntPtr handle)
        {
            uint needed;
            GetUserObjectInformation(handle, UoiName, null, 0, out needed);
            if (needed == 0 || needed > 65536) return "name-unavailable(" + Marshal.GetLastWin32Error() + ")";
            var value = new StringBuilder((int)(needed / 2));
            if (!GetUserObjectInformation(handle, UoiName, value, needed, out needed))
                return "name-error(" + Marshal.GetLastWin32Error() + ")";
            return value.ToString();
        }

        private static string Dacl(IntPtr handle)
        {
            uint information = DaclSecurityInformation;
            uint needed;
            GetUserObjectSecurity(handle, ref information, null, 0, out needed);
            if (needed == 0 || needed > 1024 * 1024)
                return "unavailable(" + Marshal.GetLastWin32Error() + ")";
            var descriptor = new byte[needed];
            if (!GetUserObjectSecurity(handle, ref information, descriptor, needed, out needed))
                return "error(" + Marshal.GetLastWin32Error() + ")";
            return new RawSecurityDescriptor(descriptor, 0).GetSddlForm(AccessControlSections.Access);
        }

        private static string TokenSids(IntPtr token)
        {
            string user = ReadSid(token, TokenUser, 0);
            uint needed;
            GetTokenInformation(token, TokenGroups, null, 0, out needed);
            if (needed == 0 || needed > 1024 * 1024)
                return "User SID=" + user + "; groups unavailable(" + Marshal.GetLastWin32Error() + ")";
            var groups = new byte[needed];
            if (!GetTokenInformation(token, TokenGroups, groups, needed, out needed))
                return "User SID=" + user + "; groups error(" + Marshal.GetLastWin32Error() + ")";
            var handle = GCHandle.Alloc(groups, GCHandleType.Pinned);
            try
            {
                IntPtr start = handle.AddrOfPinnedObject();
                uint count = unchecked((uint)Marshal.ReadInt32(start));
                int offset = Marshal.OffsetOf(typeof(TokenGroupsHeader), "First").ToInt32();
                int stride = Marshal.SizeOf(typeof(SidAndAttributes));
                var result = new StringBuilder("User SID=" + user);
                for (uint i = 0; i < count && i < 4096; i++)
                {
                    IntPtr item = IntPtr.Add(start, checked(offset + (int)i * stride));
                    var group = (SidAndAttributes)Marshal.PtrToStructure(item, typeof(SidAndAttributes));
                    if ((group.Attributes & LogonIdGroup) == LogonIdGroup)
                        result.Append("; logon SID=").Append(SidText(group.Sid));
                }
                return result.ToString();
            }
            finally { handle.Free(); }
        }

        private static string ReadSid(IntPtr token, int informationClass, int offset)
        {
            uint needed;
            GetTokenInformation(token, informationClass, null, 0, out needed);
            if (needed == 0 || needed > 65536) return "unavailable(" + Marshal.GetLastWin32Error() + ")";
            var buffer = new byte[needed];
            if (!GetTokenInformation(token, informationClass, buffer, needed, out needed))
                return "error(" + Marshal.GetLastWin32Error() + ")";
            var pinned = GCHandle.Alloc(buffer, GCHandleType.Pinned);
            try
            {
                var value = (SidAndAttributes)Marshal.PtrToStructure(IntPtr.Add(pinned.AddrOfPinnedObject(), offset), typeof(SidAndAttributes));
                return SidText(value.Sid);
            }
            finally { pinned.Free(); }
        }

        private static string SidText(IntPtr sid)
        {
            IntPtr text;
            if (!ConvertSidToStringSid(sid, out text)) return "convert-error(" + Marshal.GetLastWin32Error() + ")";
            try { return Marshal.PtrToStringUni(text); }
            finally { LocalFree(text); }
        }

        [DllImport("user32.dll", EntryPoint = "CloseWindowStation", SetLastError = true)]
        private static extern bool CloseWindowStationHandle(IntPtr handle);

        [DllImport("user32.dll", EntryPoint = "CloseDesktop", SetLastError = true)]
        private static extern bool CloseDesktopHandle(IntPtr handle);
    }
}
'@

Add-Type -TypeDefinition $source -ErrorAction Stop
$result = [WinMNG.SessionObjectsProbe]::Inspect($TargetSession)
$result | Set-Content -LiteralPath $ResultPath -Encoding utf8
Write-Output $result
