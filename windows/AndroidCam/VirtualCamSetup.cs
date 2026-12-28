using System.Diagnostics;
using System.Reflection;
using Microsoft.Win32;

namespace AndroidCam;

internal static class VirtualCamSetup
{
    public const string CameraName = "AndroidCam";
    private const string Clsid64 = @"{5C2CD55C-92AD-4999-8666-912BD3E70010}";
    private static readonly string InstallDir =
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "AndroidCam");

    public static bool IsRegistered()
    {
        using var key = Registry.ClassesRoot.OpenSubKey(@"CLSID\" + Clsid64);
        return key != null;
    }

    public static void EnsureRegistered()
    {
        if (IsRegistered()) return;
        var exe = Environment.ProcessPath;
        var start = new ProcessStartInfo
        {
            FileName = exe,
            Arguments = "--register-cam",
            UseShellExecute = true,
            Verb = "runas",
        };
        try
        {
            using var proc = Process.Start(start);
            proc?.WaitForExit();
        }
        catch
        {
            // User declined UAC.
        }
    }

    public static int RegisterFromElevatedProcess()
    {
        Directory.CreateDirectory(InstallDir);
        foreach (var name in new[] { "UnityCaptureFilter64.dll", "UnityCaptureFilter32.dll" })
        {
            var dest = Path.Combine(InstallDir, name);
            if (!ExtractEmbedded(name, dest))
            {
                var src = FindBundledDll(name);
                if (src == null) return 2;
                File.Copy(src, dest, overwrite: true);
            }
        }

        var ok64 = Regsvr(Path.Combine(InstallDir, "UnityCaptureFilter64.dll"), sixtyFourBit: true);
        var ok32 = Regsvr(Path.Combine(InstallDir, "UnityCaptureFilter32.dll"), sixtyFourBit: false);
        return ok64 ? 0 : 3;
    }

    private static bool ExtractEmbedded(string resourceName, string dest)
    {
        var asm = Assembly.GetExecutingAssembly();
        using var stream = asm.GetManifestResourceStream(resourceName);
        if (stream == null) return false;
        using var file = File.Create(dest);
        stream.CopyTo(file);
        return true;
    }

    private static string? FindBundledDll(string fileName)
    {
        var candidates = new[]
        {
            Path.Combine(AppContext.BaseDirectory, fileName),
            Path.Combine(AppContext.BaseDirectory, "native", fileName),
            Path.Combine(Path.GetDirectoryName(Environment.ProcessPath) ?? "", "native", fileName),
            Path.Combine(Path.GetDirectoryName(Environment.ProcessPath) ?? "", fileName),
        };
        return candidates.FirstOrDefault(File.Exists);
    }

    private static bool Regsvr(string dllPath, bool sixtyFourBit)
    {
        var regsvr = sixtyFourBit
            ? Path.Combine(Environment.SystemDirectory, "regsvr32.exe")
            : Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.SystemX86), "regsvr32.exe");
        var args = $"/s \"{dllPath}\" /i:UnityCaptureName={CameraName}";
        var psi = new ProcessStartInfo
        {
            FileName = regsvr,
            Arguments = args,
            UseShellExecute = false,
            CreateNoWindow = true,
        };
        using var proc = Process.Start(psi);
        proc?.WaitForExit();
        return proc is { ExitCode: 0 };
    }
}
