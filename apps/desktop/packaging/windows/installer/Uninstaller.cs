using System;
using System.Diagnostics;
using System.IO;
using System.Reflection;
using System.Text;
using System.Windows.Forms;

namespace AnvilPackaging
{
    static class UninstallProgram
    {
        const string Usage =
            "Anvil Desktop Uninstall\n" +
            "Usage: Uninstall.exe [/S] [/NoShellIntegration] [/LogFile=<path>]\n" +
            "Removes the application files and shortcuts only. Conversations, uploads and settings are kept.\n";

        static string Quote(string value)
        {
            return "\"" + value.Replace("\"", "\\\"") + "\"";
        }

        static string SelfPath()
        {
            return Process.GetCurrentProcess().MainModule.FileName;
        }

        static void RetainSelfWithoutShell()
        {
            // The temporary copy runs from %TEMP%. Windows locks a running executable, so a
            // direct delete normally fails; retain the copy for normal per-user temp cleanup
            // instead of spawning a shell process with a string-built delayed-delete command.
            try
            {
                File.Delete(SelfPath());
            }
            catch
            {
            }
        }

        static void WaitForParent(int parentPid)
        {
            if (parentPid <= 0)
            {
                return;
            }
            try
            {
                Process parent = Process.GetProcessById(parentPid);
                parent.WaitForExit(5000);
            }
            catch
            {
            }
        }

        [STAThread]
        static int Main(string[] args)
        {
            bool silent = false;
            bool noShell = false;
            bool apply = false;
            string logFile = "";
            string applyDir = "";
            int parentPid = 0;

            try
            {
                for (int i = 0; i < args.Length; i++)
                {
                    string raw = args[i] == null ? "" : args[i].Trim();
                    string lower = raw.ToLowerInvariant();
                    if (lower == "/s" || lower == "/silent" || lower == "/quiet")
                    {
                        silent = true;
                    }
                    else if (lower == "/noshellintegration")
                    {
                        noShell = true;
                    }
                    else if (lower == "/applyuninstall")
                    {
                        apply = true;
                        if (i + 1 >= args.Length)
                        {
                            throw new PackagingException("Missing uninstall directory.");
                        }
                        applyDir = args[++i];
                        if (i + 1 < args.Length)
                        {
                            int.TryParse(args[++i], out parentPid);
                        }
                    }
                    else if (lower.StartsWith("/logfile=", StringComparison.Ordinal))
                    {
                        logFile = raw.Substring("/LogFile=".Length).Trim().Trim('"');
                    }
                    else if (lower == "/?" || lower == "/help")
                    {
                        Console.Error.WriteLine(Usage);
                        return 0;
                    }
                    else
                    {
                        throw new PackagingException("Unknown uninstaller switch: " + raw);
                    }
                }
            }
            catch (Exception error)
            {
                Core.Log("Anvil Desktop Uninstall failed: " + error.Message);
                return 2;
            }

            if (!string.IsNullOrEmpty(logFile))
            {
                Core.LogPath = logFile;
            }

            if (apply)
            {
                WaitForParent(parentPid);
                int code = 0;
                try
                {
                    Core.UninstallPackage(applyDir, noShell);
                }
                catch (Exception error)
                {
                    if (!silent)
                    {
                        try
                        {
                            MessageBox.Show("Uninstall failed:\n" + error.Message, "Anvil Desktop Uninstall", MessageBoxButtons.OK, MessageBoxIcon.Error);
                        }
                        catch
                        {
                        }
                    }
                    Core.Log("Anvil Desktop Uninstall failed: " + error.Message);
                    code = 4;
                }
                RetainSelfWithoutShell();
                return code;
            }

            try
            {
                string installDir = Path.GetDirectoryName(Path.GetFullPath(SelfPath()));
                string normalized = Core.NormalizeInstallDir(installDir);
                if (!Core.IsOwnedInstall(normalized, normalized))
                {
                    throw new PackagingException("This uninstaller is not inside an owned Anvil Desktop installation.");
                }
                if (!silent)
                {
                    DialogResult answer = MessageBox.Show(
                        "Remove Anvil Desktop from\n" + normalized + "?\n\nYour conversations, uploads and settings in your per-user app data folder are kept.",
                        "Uninstall Anvil Desktop",
                        MessageBoxButtons.YesNo,
                        MessageBoxIcon.Question);
                    if (answer != DialogResult.Yes)
                    {
                        return 1;
                    }
                }
                string tempExe = Core.GetTempFilePath("anvil-uninstall-", ".exe");
                File.Copy(SelfPath(), tempExe, true);
                StringBuilder arguments = new StringBuilder();
                arguments.Append("/ApplyUninstall ");
                arguments.Append(Quote(normalized));
                arguments.Append(" ");
                arguments.Append(Process.GetCurrentProcess().Id.ToString());
                if (noShell || silent)
                {
                    if (noShell)
                    {
                        arguments.Append(" /NoShellIntegration");
                    }
                }
                if (!string.IsNullOrEmpty(logFile))
                {
                    arguments.Append(" /LogFile=");
                    arguments.Append(Quote(logFile));
                }
                if (silent)
                {
                    arguments.Append(" /S");
                }
                ProcessStartInfo info = new ProcessStartInfo(tempExe, arguments.ToString());
                info.UseShellExecute = false;
                info.CreateNoWindow = true;
                Process.Start(info);
                return 0;
            }
            catch (Exception error)
            {
                Core.Log("Anvil Desktop Uninstall failed: " + error.Message);
                if (!silent)
                {
                    try
                    {
                        MessageBox.Show("Uninstall failed:\n" + error.Message, "Anvil Desktop Uninstall", MessageBoxButtons.OK, MessageBoxIcon.Error);
                    }
                    catch
                    {
                    }
                }
                return 4;
            }
        }
    }
}
