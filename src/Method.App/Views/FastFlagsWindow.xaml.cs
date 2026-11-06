using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Windows;
using System.Windows.Controls;
using Method.Core.Launch;

namespace Method.App.Views;

/// <summary>Editor for the custom Roblox FastFlags, with a few ready-made presets.</summary>
public partial class FastFlagsWindow : Window
{
    private readonly ObservableCollection<Row> _rows = new();

    /// <summary>The edited flags, or null if cancelled.</summary>
    public Dictionary<string, string>? Result { get; private set; }

    public FastFlagsWindow(IReadOnlyDictionary<string, string> current)
    {
        InitializeComponent();
        foreach (var (k, v) in current.OrderBy(k => k.Key)) _rows.Add(new Row(k, v));
        Rows.ItemsSource = _rows;

        foreach (var preset in FastFlags.Presets)
        {
            var btn = new Button { Content = preset.Key, Padding = new Thickness(8, 2, 8, 2), Margin = new Thickness(0, 0, 6, 0) };
            var flags = preset.Value;
            btn.Click += (_, _) => ApplyPreset(flags);
            PresetButtons.Children.Add(btn);
        }
    }

    private void ApplyPreset(IReadOnlyDictionary<string, string> flags)
    {
        foreach (var (k, v) in flags)
        {
            var existing = _rows.FirstOrDefault(r => string.Equals(r.Name.Trim(), k, StringComparison.OrdinalIgnoreCase));
            if (existing is not null) existing.Value = v;
            else _rows.Add(new Row(k, v));
        }
    }

    private void Add_Click(object sender, RoutedEventArgs e) => _rows.Add(new Row("", ""));

    private void Clear_Click(object sender, RoutedEventArgs e) => _rows.Clear();

    private void Remove_Click(object sender, RoutedEventArgs e)
    {
        if (sender is Button { Tag: Row row }) _rows.Remove(row);
    }

    private void Ok_Click(object sender, RoutedEventArgs e)
    {
        var result = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        foreach (var r in _rows)
        {
            var name = r.Name.Trim();
            if (name.Length == 0) continue;
            result[name] = r.Value.Trim();
        }
        Result = result;
        DialogResult = true;
    }

    private sealed class Row : INotifyPropertyChanged
    {
        private string _name, _value;
        public Row(string name, string value) { _name = name; _value = value; }
        public string Name { get => _name; set { _name = value; Changed(nameof(Name)); } }
        public string Value { get => _value; set { _value = value; Changed(nameof(Value)); } }
        public event PropertyChangedEventHandler? PropertyChanged;
        private void Changed(string n) => PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(n));
    }
}
