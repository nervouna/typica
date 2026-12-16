using System.Runtime.InteropServices;
using Typica.Core.Editor;

namespace Typica.App.Editor;

public sealed class Win32TsfInputProfileSwitcher : ITsfInputMethodSwitcher
{
    private const uint KLF_ACTIVATE = 0x00000001;
    private const uint KL_NAMELENGTH = 9;
    private const int CPS_COMPLETE = 0x0001;
    private const int NI_COMPOSITIONSTR = 0x0015;
    private static readonly Guid GuidTftipKeyboard = new("34745C63-B2F0-4784-8B67-5E12C8701A31");

    [ComImport]
    [Guid("1F02B6C5-7842-4EE6-8A0B-9A24183A95CA")]
    [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface ITfInputProcessorProfiles
    {
        int Register(ref Guid rclsid);
        int Unregister(ref Guid rclsid);
        int AddLanguageProfile(ref Guid rclsid, ushort langid, ref Guid guidProfile, [MarshalAs(UnmanagedType.LPWStr)] string pchDesc, uint cchDesc, [MarshalAs(UnmanagedType.LPWStr)] string pchIconFile, uint cchFile, uint uIconIndex);
        int RemoveLanguageProfile(ref Guid rclsid, ushort langid, ref Guid guidProfile);
        int EnumInputProcessorInfo(out IntPtr ppEnum);
        int GetDefaultLanguageProfile(ushort langid, ref Guid catid, out Guid pclsid, out Guid pguidProfile);
        int SetDefaultLanguageProfile(ushort langid, ref Guid rclsid, ref Guid guidProfiles);
        int ActivateLanguageProfile(ref Guid rclsid, ushort langid, ref Guid guidProfiles);
        int GetActiveLanguageProfile(ref Guid rclsid, out ushort plangid, out Guid pguidProfile);
        int GetLanguageProfileDescription(ref Guid rclsid, ushort langid, ref Guid guidProfile, out IntPtr pbstrProfile);
        int GetCurrentLanguage(out ushort plangid);
        int ChangeCurrentLanguage(ushort langid);
        int GetLanguageList(out IntPtr ppLangId, out uint pulCount);
        int EnumLanguageProfiles(ushort langid, out IntPtr ppEnum);
        int EnableLanguageProfile(ref Guid rclsid, ushort langid, ref Guid guidProfile, [MarshalAs(UnmanagedType.Bool)] bool fEnable);
        int IsEnabledLanguageProfile(ref Guid rclsid, ushort langid, ref Guid guidProfile, [MarshalAs(UnmanagedType.Bool)] out bool pfEnable);
        int EnableLanguageProfileByDefault(ref Guid rclsid, ushort langid, ref Guid guidProfile, [MarshalAs(UnmanagedType.Bool)] bool fEnable);
        int SubstituteKeyboardLayout(ref Guid rclsid, ushort langid, ref Guid guidProfile, IntPtr hKL);
    }

    [ComImport]
    [Guid("AA80E801-2021-11D2-93E0-0060B067B86E")]
    [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface ITfThreadMgr
    {
        int Activate(out uint ptid);
        int Deactivate();
        int CreateDocumentMgr(out IntPtr ppdim);
        int EnumDocumentMgrs(out IntPtr ppEnum);
        int GetFocus(out IntPtr ppdimFocus);
        int SetFocus(IntPtr pdimFocus);
        int AssociateFocus(IntPtr hwnd, IntPtr pdimNew, out IntPtr ppdimPrev);
        int IsThreadFocus([MarshalAs(UnmanagedType.Bool)] out bool pfThreadFocus);
        int GetFunctionProvider(ref Guid clsid, out IntPtr ppFuncProv);
        int EnumFunctionProviders(out IntPtr ppEnum);
        int GetGlobalCompartment(out IntPtr ppCompMgr);
    }

    [DllImport("msctf.dll")]
    private static extern int TF_CreateInputProcessorProfiles(out ITfInputProcessorProfiles profiles);

    [DllImport("msctf.dll")]
    private static extern int TF_CreateThreadMgr(out ITfThreadMgr pptim);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern bool GetKeyboardLayoutNameW([Out] char[] pwszKLID);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr LoadKeyboardLayoutW(string pwszKLID, uint flags);

    [DllImport("user32.dll")]
    private static extern IntPtr ActivateKeyboardLayout(IntPtr hkl, uint flags);

    [DllImport("user32.dll")]
    private static extern IntPtr GetKeyboardLayout(uint idThread);

    [DllImport("imm32.dll")]
    private static extern IntPtr ImmGetContext(IntPtr hWnd);

    [DllImport("imm32.dll")]
    private static extern bool ImmReleaseContext(IntPtr hWnd, IntPtr hImc);

    [DllImport("imm32.dll")]
    private static extern bool ImmNotifyIME(IntPtr hImc, int dwAction, int dwIndex, int dwValue);

    public TsfInputMethodDescriptor? CurrentInputMethod()
    {
        if (!OperatingSystem.IsWindows())
        {
            return null;
        }

        try
        {
            var klidBuf = new char[(int)KL_NAMELENGTH];
            var klid = GetKeyboardLayoutNameW(klidBuf)
                ? new string(klidBuf).TrimEnd('\0')
                : string.Empty;

            if (TF_CreateInputProcessorProfiles(out var profiles) == 0 && profiles is not null)
            {
                try
                {
                    var cat = GuidTftipKeyboard;
                    if (profiles.GetCurrentLanguage(out var langId) == 0)
                    {
                        var isAsciiLang = (langId & 0x03FF) == 0x0009;
                        var id = string.IsNullOrEmpty(klid) ? $"tsf:{langId:X4}" : $"klid:{klid}:{langId:X4}";
                        return new TsfInputMethodDescriptor(id, id, isAsciiLang, TsfImeBackend.Win32Tsf);
                    }
                }
                finally
                {
                    Marshal.ReleaseComObject(profiles);
                }
            }

            if (!string.IsNullOrEmpty(klid))
            {
                var hkl = GetKeyboardLayout(0);
                var langId = (ushort)((long)hkl & 0xFFFF);
                var isAscii = (langId & 0x03FF) == 0x0009;
                return new TsfInputMethodDescriptor($"klid:{klid}", klid, isAscii, TsfImeBackend.Win32Tsf);
            }
        }
        catch
        {
        }

        return null;
    }

    public string? AsciiInputMethodId() => OperatingSystem.IsWindows() ? "klid:00000409:0409" : null;

    public bool SelectInputMethod(string id)
    {
        if (!OperatingSystem.IsWindows() || string.IsNullOrWhiteSpace(id))
        {
            return false;
        }

        try
        {
            var parts = id.Split(':');
            if (parts.Length >= 2 && parts[0] == "klid")
            {
                var klid = parts[1];
                var hkl = LoadKeyboardLayoutW(klid, KLF_ACTIVATE);
                if (hkl != IntPtr.Zero)
                {
                    ActivateKeyboardLayout(hkl, 0);
                }
            }

            if (parts.Length >= 3 &&
                ushort.TryParse(parts[2], System.Globalization.NumberStyles.HexNumber, null, out var langId) &&
                TF_CreateInputProcessorProfiles(out var profiles) == 0 &&
                profiles is not null)
            {
                try
                {
                    return profiles.ChangeCurrentLanguage(langId) == 0;
                }
                finally
                {
                    Marshal.ReleaseComObject(profiles);
                }
            }

            return true;
        }
        catch
        {
            return false;
        }
    }

    public static void FlushWindowComposition(IntPtr hwnd)
    {
        if (!OperatingSystem.IsWindows() || hwnd == IntPtr.Zero)
        {
            return;
        }

        try
        {
            if (TF_CreateThreadMgr(out var threadMgr) == 0 && threadMgr is not null)
            {
                try
                {
                    if (threadMgr.GetFocus(out var docMgr) == 0 && docMgr != IntPtr.Zero)
                    {
                        Marshal.Release(docMgr);
                    }
                }
                finally
                {
                    Marshal.ReleaseComObject(threadMgr);
                }
            }

            var himc = ImmGetContext(hwnd);
            if (himc != IntPtr.Zero)
            {
                try
                {
                    ImmNotifyIME(himc, NI_COMPOSITIONSTR, CPS_COMPLETE, 0);
                }
                finally
                {
                    ImmReleaseContext(hwnd, himc);
                }
            }
        }
        catch
        {
        }
    }
}
