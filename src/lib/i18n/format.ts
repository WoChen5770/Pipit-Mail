import { translate } from "./catalog.ts";
import { locales, type UiLanguage } from "./types.ts";

type DateValue = Date | number;

function dayNumber(value: Date) {
  return Date.UTC(value.getFullYear(), value.getMonth(), value.getDate()) / 86_400_000;
}

function dateFormatter(locale: string, defaults: Intl.DateTimeFormatOptions) {
  const defaultFormatter = new Intl.DateTimeFormat(locale, defaults);
  const byRef = new WeakMap<Intl.DateTimeFormatOptions, Intl.DateTimeFormat>();
  const formatters = new Map<string, Intl.DateTimeFormat>();
  return (value: DateValue, options?: Intl.DateTimeFormatOptions) => {
    if (!options) return defaultFormatter.format(value);
    let formatter = byRef.get(options);
    if (!formatter) {
      const key = JSON.stringify(options);
      formatter = formatters.get(key);
      if (!formatter) {
        formatter = new Intl.DateTimeFormat(locale, options);
        formatters.set(key, formatter);
      }
      byRef.set(options, formatter);
    }
    return formatter.format(value);
  };
}

export function createFormatters(language: UiLanguage) {
  const locale = locales[language];
  const formatDate = dateFormatter(locale, { dateStyle: "medium" });
  const formatTime = dateFormatter(locale, { timeStyle: "short" });
  const formatDateTime = dateFormatter(locale, { dateStyle: "medium", timeStyle: "short" });
  const formatNumber = new Intl.NumberFormat(locale).format;
  const sizeNumber = new Intl.NumberFormat(locale, { minimumFractionDigits: 1, maximumFractionDigits: 1 }).format;
  const units = { second: "秒", minute: "分钟", hour: "小时", day: "天" } as const;
  const intervalFormatters = {
    second: new Intl.NumberFormat(locale, { style: "unit", unit: "second", unitDisplay: "long" }),
    minute: new Intl.NumberFormat(locale, { style: "unit", unit: "minute", unitDisplay: "long" }),
    hour: new Intl.NumberFormat(locale, { style: "unit", unit: "hour", unitDisplay: "long" }),
    day: new Intl.NumberFormat(locale, { style: "unit", unit: "day", unitDisplay: "long" }),
  };
  return {
    formatDate,
    formatTime,
    formatDateTime,
    formatNumber,
    formatBytes(bytes: number) {
      if (bytes < 1024) return `${formatNumber(bytes)} B`;
      if (bytes < 1024 ** 2) return `${sizeNumber(bytes / 1024)} KiB`;
      return `${sizeNumber(bytes / 1024 ** 2)} MiB`;
    },
    formatCalendarDate(value: string, options: Intl.DateTimeFormatOptions = { dateStyle: "medium" }) {
      return formatDate(new Date(`${value}T00:00:00Z`), { ...options, timeZone: "UTC" });
    },
    formatRelativeDate(value: DateValue, now = new Date(), options?: Intl.DateTimeFormatOptions) {
      const date = new Date(value);
      const days = dayNumber(date) - dayNumber(now);
      if (days === 0) return translate(language, "common.today");
      if (days === -1) return translate(language, "common.yesterday");
      if (days === 1) return translate(language, "common.tomorrow");
      return formatDate(date, options);
    },
    formatInterval(value: number, unit: keyof typeof units) {
      return language === "zh_cn" ? `${formatNumber(value)} ${units[unit]}` : intervalFormatters[unit].format(value);
    },
  };
}

export const formatters = { zh_cn: createFormatters("zh_cn"), en: createFormatters("en") };
