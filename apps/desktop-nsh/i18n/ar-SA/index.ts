import common from './common.json'
import image from './image.json'
import update from './update.json'
import routes from './routes.json'
import chat from './chat.json'
import model from './model.json'
import thread from './thread.json'
import dialog from './dialog.json'
import settings from './settings.json'
import mcp from './mcp.json'
import welcome from './welcome.json'
import artifacts from './artifacts.json'
import sync from './sync.json'
import toolCall from './toolCall.json'
import components from './components.json'
import about from './about.json'
import contextMenu from './contextMenu.json'
import promptSetting from './promptSetting.json'
import traceDialog from './traceDialog.json'
import tapeInspector from './tapeInspector.json'
import plan from './plan.json'
import chatgpt from './chatgpt.json'

// Individual top-level keys
const others = {
  Silicon: 'SiliconFlow',
  Qiniu: 'Qiniu',
  QwenLM: 'نموذج Qwen',
  Doubao: 'Volcano Engine',
  PPIO: 'PPIO Cloud',
  Moonshot: 'Moonshot AI',
  DashScope: 'Alibaba Bailian',
  Hunyuan: 'Hunyuan',
  searchDisclaimer:
    'DeepChat أداة مساعدة فحسب، تنظّم وتلخّص البيانات العامة التي تعيدها محركات البحث عندما يبدأ المستخدمون البحث بأنفسهم، لمساعدتهم على عرض نتائج البحث وفهمها بسهولة أكبر.\n1. استخدام البيانات العامة\nيعالج هذا البرنامج فقط البيانات المتاحة للعموم على المواقع المستهدفة أو محركات البحث دون الحاجة إلى تسجيل الدخول. قبل الاستخدام، تأكّد من مراجعة شروط خدمة الموقع المستهدف أو محرك البحث والالتزام بها، لضمان أن استخدامك قانوني ومتوافق مع الأنظمة.\n2. دقة المعلومات والمسؤولية\nالمحتوى الذي ينظّمه هذا البرنامج ويولّده مرجعي فقط، ولا يشكّل أي نوع من المشورة القانونية أو التجارية أو غيرها. لا يقدّم المطوّرون أي ضمانات بشأن دقة نتائج البحث أو اكتمالها أو حداثتها أو قانونيتها، وتقع مسؤولية أي عواقب تنشأ عن استخدام هذا البرنامج على المستخدم وحده.\n3. بند إخلاء المسؤولية\nيُقدَّم هذا البرنامج «كما هو»، ولا يتحمّل المطوّرون أي ضمان أو مسؤولية صريحة أو ضمنية عن أدائه أو استقراره أو ملاءمته. وفي أثناء استخدام هذا البرنامج، لا يتحمّل المطوّرون أي مسؤولية عن أي نزاعات أو خسائر أو التزامات قانونية تنشأ عن مخالفة الأنظمة ذات الصلة أو قواعد الموقع المستهدف.\n4. مسؤولية المستخدم\nقبل استخدام هذا البرنامج، ينبغي للمستخدمين أن يفهموا ويتأكدوا تمامًا من أن استخدامهم لن ينتهك حقوق الملكية الفكرية أو الأسرار التجارية أو أي حقوق مشروعة أخرى للغير. وتقع على عاتق المستخدمين وحدهم أي نزاعات قانونية وعواقب تنشأ عن الاستخدام غير السليم لهذا البرنامج.\nاستخدام هذا البرنامج يعني أن المستخدم قرأ جميع شروط إخلاء المسؤولية هذه وفهمها ووافق عليها. إذا كانت لديك أي أسئلة، فيُرجى استشارة مستشار قانوني متخصص.'
}

export default {
  common,
  image,
  update,
  routes,
  chat,
  model,
  thread,
  dialog,
  settings,
  mcp,
  welcome,
  artifacts,
  sync,
  toolCall,
  components,
  about,
  contextMenu,
  promptSetting,
  traceDialog,
  tapeInspector,
  plan,
  chatgpt,
  ...others
}
