namespace AndroidCam;

internal static class Program
{
    [STAThread]
    private static int Main(string[] args)
    {
        if (args.Any(a => string.Equals(a, "--register-cam", StringComparison.OrdinalIgnoreCase)))
            return VirtualCamSetup.RegisterFromElevatedProcess();

        Application.SetHighDpiMode(HighDpiMode.PerMonitorV2);
        ApplicationConfiguration.Initialize();
        Application.SetUnhandledExceptionMode(UnhandledExceptionMode.CatchException);
        Application.ThreadException += (_, e) =>
        {
            try { System.Diagnostics.Debug.WriteLine(e.Exception); } catch { }
        };
        AppDomain.CurrentDomain.UnhandledException += (_, e) =>
        {
            try { System.Diagnostics.Debug.WriteLine(e.ExceptionObject); } catch { }
        };
        VirtualCamSetup.EnsureRegistered();
        Application.Run(new MainForm());
        return 0;
    }
}
