using System;
using System.Drawing;
using System.IO;
using System.Windows.Forms;

namespace AnvilPackaging
{
    sealed class InstallerOptions
    {
        public bool Silent;
        public bool NoShellIntegration;
        public bool NoLaunch;
        public bool Launch;
        public bool Rollback;
        public bool Uninstall;
        public bool Help;
        public bool InstallDirSpecified;
        public string InstallDir;
        public string LogFile;
    }

    static class Program
    {
        const string Usage =
            "Anvil Desktop Setup " + BuildInfo.Version + "\n" +
            "Usage: Anvil-Desktop-Setup-<version>.exe [switches]\n" +
            "  /InstallDir=<absolute path>  Install into this directory (per-user default otherwise)\n" +
            "  /S, /Silent                  Run without the installer window\n" +
            "  /NoShellIntegration          Do not create Start Menu/desktop shortcuts\n" +
            "  /NoLaunch                    Do not launch Anvil Desktop after installing\n" +
            "  /Launch                      Launch Anvil Desktop after a silent install\n" +
            "  /Rollback                    Restore the previous version retained by the last upgrade\n" +
            "  /Uninstall                   Uninstall the owned installation without touching user data\n" +
            "  /LogFile=<path>              Append installer diagnostics to a file\n";

        static InstallerOptions ParseOptions(string[] args)
        {
            InstallerOptions options = new InstallerOptions();
            foreach (string raw in args)
            {
                string arg = raw == null ? "" : raw.Trim();
                string lower = arg.ToLowerInvariant();
                if (lower == "/s" || lower == "/silent" || lower == "/quiet")
                {
                    options.Silent = true;
                }
                else if (lower == "/noshellintegration")
                {
                    options.NoShellIntegration = true;
                }
                else if (lower == "/nolaunch")
                {
                    options.NoLaunch = true;
                }
                else if (lower == "/launch")
                {
                    options.Launch = true;
                }
                else if (lower == "/rollback")
                {
                    options.Rollback = true;
                }
                else if (lower == "/uninstall")
                {
                    options.Uninstall = true;
                }
                else if (lower == "/?" || lower == "/help" || lower == "-h" || lower == "--help")
                {
                    options.Help = true;
                }
                else if (lower.StartsWith("/installdir=", StringComparison.Ordinal))
                {
                    string value = arg.Substring("/InstallDir=".Length).Trim().Trim('"').Trim();
                    if (value.Length == 0)
                    {
                        throw new PackagingException("/InstallDir requires a non-empty absolute path.");
                    }
                    options.InstallDir = value;
                    options.InstallDirSpecified = true;
                }
                else if (lower.StartsWith("/logfile=", StringComparison.Ordinal))
                {
                    options.LogFile = arg.Substring("/LogFile=".Length).Trim().Trim('"');
                }
                else
                {
                    throw new PackagingException("Unknown installer switch: " + raw);
                }
            }
            if (options.Rollback && options.Uninstall)
            {
                throw new PackagingException("/Rollback and /Uninstall cannot be combined.");
            }
            return options;
        }

        internal static string ProcessExePath()
        {
            return System.Diagnostics.Process.GetCurrentProcess().MainModule.FileName;
        }

        static void ShowError(string message, bool silent)
        {
            if (!silent)
            {
                try
                {
                    MessageBox.Show(message, "Anvil Desktop Setup", MessageBoxButtons.OK, MessageBoxIcon.Error);
                }
                catch
                {
                }
            }
        }

        [STAThread]
        static int Main(string[] args)
        {
            InstallerOptions options;
            try
            {
                options = ParseOptions(args);
            }
            catch (Exception error)
            {
                Core.Log(error.Message);
                Console.Error.WriteLine(Usage);
                return 2;
            }
            if (options.Help)
            {
                Console.Error.WriteLine(Usage);
                return 0;
            }
            if (!string.IsNullOrEmpty(options.LogFile))
            {
                Core.LogPath = options.LogFile;
            }
            try
            {
                if (options.Uninstall)
                {
                    string target = options.InstallDirSpecified ? options.InstallDir : Core.DefaultInstallDir();
                    Core.UninstallPackage(target, options.NoShellIntegration);
                    return 0;
                }
                if (options.Rollback)
                {
                    string target = options.InstallDirSpecified ? options.InstallDir : Core.DefaultInstallDir();
                    Core.RollbackPackage(target);
                    return 0;
                }
                if (options.Silent)
                {
                    string target = options.InstallDirSpecified ? options.InstallDir : Core.DefaultInstallDir();
                    Core.InstallPackage(target, !options.NoShellIntegration, ProcessExePath());
                    if (options.Launch && !options.NoLaunch)
                    {
                        Core.LaunchInstalled(target);
                    }
                    return 0;
                }
                Application.EnableVisualStyles();
                Application.SetCompatibleTextRenderingDefault(false);
                string initialDir = options.InstallDirSpecified ? options.InstallDir : Core.DefaultInstallDir();
                InstallerForm form = new InstallerForm(initialDir, !options.NoShellIntegration, !options.NoLaunch);
                Application.Run(form);
                return form.ExitCode;
            }
            catch (Exception error)
            {
                Core.Log("Anvil Desktop Setup failed: " + error.Message);
                ShowError(error.Message, options.Silent);
                return 4;
            }
        }
    }

    sealed class InstallerForm : Form
    {
        readonly TextBox installDirBox;
        readonly CheckBox shortcutsBox;
        readonly CheckBox launchBox;
        readonly Button installButton;
        readonly Button cancelButton;
        readonly Button browseButton;
        public int ExitCode = 1;

        public InstallerForm(string initialDir, bool shellDefault, bool launchDefault)
        {
            Text = "Anvil Desktop Setup " + BuildInfo.Version;
            FormBorderStyle = FormBorderStyle.FixedDialog;
            StartPosition = FormStartPosition.CenterScreen;
            MaximizeBox = false;
            MinimizeBox = false;
            ClientSize = new Size(560, 230);
            try
            {
                Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath);
            }
            catch
            {
            }

            Label title = new Label();
            title.Text = "Install Anvil Desktop " + BuildInfo.Version + " for this user";
            title.Font = new Font(title.Font, FontStyle.Bold);
            title.Location = new Point(18, 16);
            title.Size = new Size(520, 24);
            Controls.Add(title);

            Label description = new Label();
            description.Text = "No administrator rights are required. Application files are installed below;\nconversations, uploads and settings remain in your per-user app data folder.";
            description.Location = new Point(18, 44);
            description.Size = new Size(520, 38);
            Controls.Add(description);

            Label dirLabel = new Label();
            dirLabel.Text = "Install folder:";
            dirLabel.Location = new Point(18, 92);
            dirLabel.Size = new Size(110, 20);
            Controls.Add(dirLabel);

            installDirBox = new TextBox();
            installDirBox.Text = initialDir;
            installDirBox.Location = new Point(130, 88);
            installDirBox.Size = new Size(332, 22);
            Controls.Add(installDirBox);

            browseButton = new Button();
            browseButton.Text = "Browse...";
            browseButton.Location = new Point(468, 87);
            browseButton.Size = new Size(74, 24);
            browseButton.Click += BrowseClicked;
            Controls.Add(browseButton);

            shortcutsBox = new CheckBox();
            shortcutsBox.Text = "Create Start Menu and desktop shortcuts";
            shortcutsBox.Checked = shellDefault;
            shortcutsBox.Location = new Point(130, 120);
            shortcutsBox.Size = new Size(332, 22);
            Controls.Add(shortcutsBox);

            launchBox = new CheckBox();
            launchBox.Text = "Launch Anvil Desktop after installing";
            launchBox.Checked = launchDefault;
            launchBox.Location = new Point(130, 146);
            launchBox.Size = new Size(332, 22);
            Controls.Add(launchBox);

            Label notice = new Label();
            notice.Text = "By installing, you accept the licenses included in this package.";
            notice.ForeColor = SystemColors.GrayText;
            notice.Location = new Point(18, 178);
            notice.Size = new Size(350, 20);
            Controls.Add(notice);

            installButton = new Button();
            installButton.Text = "Install";
            installButton.Location = new Point(382, 188);
            installButton.Size = new Size(88, 28);
            installButton.Click += InstallClicked;
            Controls.Add(installButton);

            cancelButton = new Button();
            cancelButton.Text = "Cancel";
            cancelButton.Location = new Point(476, 188);
            cancelButton.Size = new Size(66, 28);
            cancelButton.Click += CancelClicked;
            Controls.Add(cancelButton);
            AcceptButton = installButton;
            CancelButton = cancelButton;
        }

        void BrowseClicked(object sender, EventArgs e)
        {
            using (FolderBrowserDialog dialog = new FolderBrowserDialog())
            {
                dialog.Description = "Choose the per-user folder for Anvil Desktop";
                dialog.ShowNewFolderButton = true;
                try
                {
                    if (Directory.Exists(installDirBox.Text))
                    {
                        dialog.SelectedPath = installDirBox.Text;
                    }
                }
                catch
                {
                }
                if (dialog.ShowDialog(this) == DialogResult.OK)
                {
                    installDirBox.Text = dialog.SelectedPath;
                }
            }
        }

        void CancelClicked(object sender, EventArgs e)
        {
            ExitCode = 1;
            Close();
        }

        void InstallClicked(object sender, EventArgs e)
        {
            string target = installDirBox.Text;
            bool shell = shortcutsBox.Checked;
            bool launch = launchBox.Checked;
            installButton.Enabled = false;
            browseButton.Enabled = false;
            UseWaitCursor = true;
            try
            {
                Core.InstallPackage(target, shell, Program.ProcessExePath());
                string normalized = Core.NormalizeInstallDir(target);
                if (launch)
                {
                    Core.LaunchInstalled(normalized);
                }
                MessageBox.Show(this, "Anvil Desktop " + BuildInfo.Version + " was installed to\n" + normalized, "Anvil Desktop Setup", MessageBoxButtons.OK, MessageBoxIcon.Information);
                ExitCode = 0;
                Close();
            }
            catch (Exception error)
            {
                MessageBox.Show(this, "Installation failed:\n" + error.Message, "Anvil Desktop Setup", MessageBoxButtons.OK, MessageBoxIcon.Error);
                installButton.Enabled = true;
                browseButton.Enabled = true;
                UseWaitCursor = false;
            }
        }
    }
}
