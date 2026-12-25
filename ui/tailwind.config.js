/** @type {import('tailwindcss').Config} */
export default {
  content: ['./index.html', './src/**/*.{ts,tsx}'],
  theme: {
    extend: {
      colors: {
        obsidian: '#09090B',
        panel: '#111114',
        elevated: '#18181B',
        subtle: '#1F1F23',
        border: '#27272A',
        ink: '#F4F4F5',
        muted: '#A1A1AA',
        dim: '#71717A',
        emerald: '#10B981',
        crimson: '#EF4444',
        amber: '#FBBF24',
        sky: '#38BDF8',
      },
      fontFamily: {
        sans: ['Inter', '-apple-system', 'BlinkMacSystemFont', 'Segoe UI', 'system-ui', 'sans-serif'],
        mono: [
          'JetBrains Mono',
          'Cascadia Mono',
          'SFMono-Regular',
          'ui-monospace',
          'Menlo',
          'Consolas',
          'monospace',
        ],
      },
    },
  },
  plugins: [],
};
