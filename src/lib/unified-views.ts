import { FileText, Inbox, ListTodo, Newspaper, Paperclip, Send, Star, UploadCloud, UsersRound } from "lucide-react";

export const sidebarViews = [
  { id: "inbox", icon: Inbox }, { id: "starred", icon: Star }, { id: "sent", icon: Send },
  { id: "drafts", icon: FileText }, { id: "outbox", icon: UploadCloud }, { id: "contacts", icon: UsersRound },
  { id: "ai-summary", icon: Newspaper }, { id: "todos", icon: ListTodo }, { id: "attachments", icon: Paperclip },
] as const;

export const configurableUnifiedViews = sidebarViews.filter((entry) => entry.id !== "outbox");
export type UnifiedView = (typeof configurableUnifiedViews)[number]["id"];
