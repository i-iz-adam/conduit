import type { CardBodyProps } from "../registry";
import { argsOf, asText } from "../../../lib/cardData";
import { EditableField } from "../EditableField";

/** `draft_event`: every field is an editable tool argument (`data.args`). `start` follows the time card feeding it. */
export function CalendarEventCard({ card, edit }: CardBodyProps) {
  const a = argsOf(card.data);
  const attendees = Array.isArray(a.attendees) ? (a.attendees as unknown[]).map(asText).join(", ") : "";
  return (
    <div className="space-y-2 p-3">
      <EditableField mono={false} label="Title" value={asText(a.title)} onCommit={(v) => edit("/args/title", v)} />
      <EditableField label="Start" value={asText(a.start)} onCommit={(v) => edit("/args/start", v)} />
      <EditableField label="End" value={asText(a.end)} onCommit={(v) => edit("/args/end", v)} placeholder="optional" />
      {attendees && <div className="pl-16 font-mono text-[10px] text-slate-400">with {attendees}</div>}
      <div className="rounded-lg border border-dashed px-2 py-1.5 font-mono text-[10px] text-slate-500">Draft only. Creating it on a calendar arrives with the Google Calendar connector.</div>
    </div>
  );
}
