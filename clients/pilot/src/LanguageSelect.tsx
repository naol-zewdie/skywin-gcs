// Language picker (NF-07). The label stays bilingual so an operator can find it in either language.

import { LANGS, setLanguage, useLanguage, type Lang } from "@skywin/shared";

export function LanguageSelect({ className = "units-select" }: { className?: string }) {
  const lang = useLanguage();
  return (
    <select className={className} value={lang} onChange={(e) => setLanguage(e.target.value as Lang)} aria-label="Language / ቋንቋ" title="Language / ቋንቋ">
      {(Object.keys(LANGS) as Lang[]).map((l) => (
        <option key={l} value={l}>
          {LANGS[l]}
        </option>
      ))}
    </select>
  );
}
