using System.Collections.ObjectModel;
using System.Windows;
using Method.App.ViewModels;

namespace Method.App.Views;

public partial class ActivityWindow : Window
{
    public ActivityWindow(ObservableCollection<ActivityEntry> activity)
    {
        InitializeComponent();
        Items.ItemsSource = activity; // live view of the feed
    }
}
