<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="0 0 512 512">
  <title>Qommander</title>
  <desc>A dark window holding two file panels side by side, the left one active with a highlight bar, and an arrow in the main color carrying a file across from left to right, each piece with a hard shadow.</desc>
  <defs>
    <linearGradient id="main" x1="0" y1="0" x2="1" y2="1">
      <stop stop-color="{{ icon_main }}"/>
      <stop offset="1" stop-color="{{ icon_main_end }}"/>
    </linearGradient>
  </defs>
  <g transform="translate(256 256) scale(1.2) translate(-256 -256)">
    <!-- The window; one hard shadow, as the terminals. -->
    <rect x="84" y="84" width="344" height="344" rx="26" fill="{{ icon_shadow }}" transform="translate(0 8)"/>
    <rect x="84" y="84" width="344" height="344" rx="26" fill="{{ icon_body }}" stroke="{{ icon_edge }}" stroke-width="3"/>
    <!-- Two panels. -->
    <rect x="112" y="112" width="136" height="288" rx="14" fill="{{ icon_edge }}" opacity=".55"/>
    <rect x="264" y="112" width="136" height="288" rx="14" fill="{{ icon_edge }}" opacity=".55"/>
    <!-- The active panel's bar, in the highlight. -->
    <rect x="112" y="112" width="136" height="26" rx="13" fill="{{ icon_mark }}"/>
    <!-- File names. -->
    <g fill="{{ icon_paper }}" opacity=".6">
      <rect x="132" y="164" width="84" height="14" rx="7"/>
      <rect x="132" y="196" width="60" height="14" rx="7"/>
      <rect x="132" y="324" width="72" height="14" rx="7"/>
      <rect x="132" y="356" width="52" height="14" rx="7"/>
      <rect x="284" y="164" width="72" height="14" rx="7"/>
      <rect x="284" y="196" width="88" height="14" rx="7"/>
      <rect x="284" y="324" width="56" height="14" rx="7"/>
      <rect x="284" y="356" width="80" height="14" rx="7"/>
    </g>
    <!-- The arrow from left to right; its hard shadow first. -->
    <path d="M150 262H342M306 226L346 262L306 298" fill="none" stroke="{{ icon_shadow }}" stroke-width="34" stroke-linecap="round" stroke-linejoin="round" transform="translate(0 8)"/>
    <path d="M150 262H342M306 226L346 262L306 298" fill="none" stroke="url(#main)" stroke-width="34" stroke-linecap="round" stroke-linejoin="round"/>
  </g>
</svg>
