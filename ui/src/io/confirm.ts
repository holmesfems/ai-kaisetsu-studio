// 確かめのダイアログ。
// window.confirm は使わない: tauri-plugin-dialog が起動時に window.confirm を async 関数に差し替えるので、
// `if (confirm(…))` は Promise（常に真）を見て、答えを待たずに先へ進んでしまう（#38）。
// ui/test/confirm.test.ts が、ui/src で confirm( を直に呼んでいないことを確かめる。
import { confirm as dialogConfirm } from "@tauri-apps/plugin-dialog";
import { toastError } from "../state";

/** 「OK」なら true。ダイアログを出せなかったときは知らせて false（消す・戻すなどを進めない） */
export async function askConfirm(message: string): Promise<boolean> {
  try {
    return await dialogConfirm(message, { title: "AK Studio", kind: "warning" });
  } catch (e) {
    toastError("確かめのダイアログを出せませんでした", e);
    return false;
  }
}
