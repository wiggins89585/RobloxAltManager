using System.Windows;
using Method.Core.Bootstrapper;

namespace Method.App.Views;

/// <summary>Shows progress while Method downloads/installs the Roblox client.</summary>
public partial class BootstrapWindow : Window
{
    public BootstrapWindow()
    {
        InitializeComponent();
    }

    public void Update(BootstrapProgress p)
    {
        StatusText.Text = p.Message;
        Bar.Value = Math.Clamp(p.Percent, 0, 100);
    }

    /// <summary>Switches the window to an error state the user must dismiss.</summary>
    public void ShowError(string message)
    {
        StatusText.Text = "Couldn't install Roblox: " + message;
        Bar.Visibility = Visibility.Collapsed;
        CloseButton.Visibility = Visibility.Visible;
    }

    private void Close_Click(object sender, RoutedEventArgs e) => DialogResult = false;
}
